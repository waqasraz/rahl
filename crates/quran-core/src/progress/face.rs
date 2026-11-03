//! The reading-progress sleep screen. On the clock face's star lattice, a
//! medallion holds the khatam: a ring of the 30 juz filling as they are
//! read, the share read in large numerals. Below it, the current juz as a
//! bar ("8 pages to finish Juz 15"), the day the khatam will be complete
//! at the reader's pace (Gregorian and Hijri), the last seven days as a bar
//! chart beside the streak, and a hadith on keeping to a deed.
//!
//! Drawn once when the reader sleeps: nothing on it moves with the minute,
//! so the device never wakes to redraw it. Every line still reads true the
//! next day (a date, not "in 36 days").
//!
//! It shares the clock face's border, lattice, dividers, inks and type
//! ([`crate::clock::assets`]); the English that changes (counts, sentences)
//! is set in the UI font. Portrait for the sleep screen; landscape (lattice
//! and medallion on the left) when shown in the app on a sideways screen.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::canvas::Canvas;
use crate::clock::assets::{Assets, Run};
use crate::clock::{self, Area, Insets, Pen, BLACK, DARK, LIGHT};
use crate::output::{to_gray, to_tones, Planes, ToneBands, ToneCurve};
use crate::uifont;
use crate::vector::{self, Mode, Path};

use super::{juz_of, juz_pages, Day, Khatam, Summary};

const TAU: f32 = core::f32::consts::TAU;
const QUARTER: f32 = core::f32::consts::FRAC_PI_2;

/// What the screen shows, gathered by the app.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    pub summary: Summary,
    /// First pages of the 30 juz (the pack's juz table).
    pub juz: [u16; 30],
    /// The surah at the khatam's next page (its Latin name).
    pub surah: Option<String>,
    /// Days added to the calculated Hijri date (the clock's setting).
    pub hijri_adjust: i8,
    /// Congratulate on the khatam just completed, whatever began since.
    pub celebrate: bool,
    /// Shown in the app as it happens, so "today" is today. The sleep
    /// screen names the day instead: it stays up into the next.
    pub live: bool,
}

/// What the medallion holds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hero {
    /// The khatam in progress.
    Khatam(Khatam),
    /// A khatam just completed.
    Done,
    /// None in progress: an invitation to begin.
    Begin,
}

/// What the medallion holds: congratulations within a week of a khatam
/// (or when asked), else the khatam in progress, else an invitation.
fn hero(f: &Facts) -> Hero {
    if f.celebrate || f.summary.just_completed() {
        Hero::Done
    } else {
        f.summary.khatam.map_or(Hero::Begin, Hero::Khatam)
    }
}

/// Where everything goes on one screen. Sizes scale with the visible area
/// against the X4's (464×786 portrait, 786×464 on its side).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    area: Area,
    landscape: bool,
}

impl Layout {
    /// The layout of a `width`×`height` screen whose bezel hides `insets`:
    /// landscape when the visible area is wider than it is tall.
    pub fn new(width: u32, height: u32, insets: Insets) -> Layout {
        let vw = width.saturating_sub(insets.left + insets.right).max(1) as f32;
        let vh = height.saturating_sub(insets.top + insets.bottom).max(1) as f32;
        let landscape = vw > vh;
        let (dw, dh) = if landscape { (786.0, 464.0) } else { (464.0, 786.0) };
        let s = (vw / dw).min(vh / dh);
        Layout { width, height, area: Area { x: insets.left as f32, y: insets.top as f32, w: vw, h: vh, s }, landscape }
    }

    fn px(&self, v: f32) -> f32 {
        self.area.px(v)
    }

    /// The X4's visible area, in this orientation: what positions are
    /// designed on.
    fn design(&self) -> (f32, f32) {
        if self.landscape { (786.0, 464.0) } else { (464.0, 786.0) }
    }

    /// A y position designed on the X4 → pixels here, spreading extra
    /// height evenly.
    fn y(&self, v: f32) -> f32 {
        self.area.y + v * self.area.h / self.design().1
    }

    fn x(&self, v: f32) -> f32 {
        self.area.x + v * self.area.w / self.design().0
    }
}

/// The places of the parts on one layout.
struct Spots {
    /// The lattice band (x0, y0, x1, y1).
    band: (f32, f32, f32, f32),
    /// The medallion: centre and outer radius.
    med: (f32, f32, f32),
    /// The text column, left and right.
    col: (f32, f32),
    /// Tops of the khatam's place line and the juz label.
    place: f32,
    juz: f32,
    div1: f32,
    /// Baseline of the finishing date.
    date: f32,
    div2: f32,
    /// The chart's baseline (its bars stand on it).
    chart: f32,
    /// Top of the week's line.
    week: f32,
    /// Baseline of the hadith's Arabic.
    hadith: f32,
}

/// Where the parts go. Portrait: the lattice band and medallion on top,
/// the text under them. Landscape: the band on the left, the text beside.
fn spots(l: &Layout) -> Spots {
    let (ix0, iy0, ix1, iy1) = clock::border_inner(&l.area);
    if l.landscape {
        let split = l.x(300.0);
        let r = l.px(118.0).min((split - ix0) / 2.0 - l.px(12.0)).min((iy1 - iy0) / 2.0 - l.px(12.0));
        Spots {
            band: (ix0, iy0, split, iy1),
            med: ((ix0 + split) / 2.0, (iy0 + iy1) / 2.0, r),
            col: (split + l.px(28.0), ix1 - l.px(22.0)),
            place: l.y(48.0),
            juz: l.y(72.0),
            div1: l.y(124.0),
            date: l.y(184.0),
            div2: l.y(226.0),
            chart: l.y(312.0),
            week: l.y(338.0),
            hadith: l.y(384.0),
        }
    } else {
        let plinth = l.y(300.0);
        let r = l.px(124.0).min((ix1 - ix0) / 2.0 - l.px(16.0)).min((plinth - iy0) / 2.0 - l.px(6.0));
        Spots {
            band: (ix0, iy0, ix1, plinth),
            med: ((ix0 + ix1) / 2.0, (iy0 + plinth) / 2.0, r),
            col: (ix0 + l.px(22.0), ix1 - l.px(22.0)),
            place: l.y(316.0),
            juz: l.y(346.0),
            div1: l.y(402.0),
            date: l.y(466.0),
            div2: l.y(512.0),
            chart: l.y(608.0),
            week: l.y(638.0),
            hadith: l.y(694.0),
        }
    }
}

/// Draw the screen onto a cleared canvas of the layout's size.
pub fn draw(canvas: &mut Canvas, a: &Assets<'_>, l: &Layout, f: &Facts) {
    let sp = spots(l);
    let hero = hero(f);
    let mut pen = Pen::new(a);
    clock::border(canvas, &l.area);
    band(canvas, l, &sp);
    medallion(canvas, &mut pen, l, &sp, f, hero);
    place(canvas, l, &sp, f, hero);
    let cx = (sp.col.0 + sp.col.1) / 2.0;
    let half = ((sp.col.1 - sp.col.0) / 2.0 - l.px(24.0)).min(l.px(120.0));
    clock::divider(canvas, &l.area, cx, sp.div1, half);
    projection(canvas, &mut pen, l, &sp, f, hero);
    clock::divider(canvas, &l.area, cx, sp.div2, half);
    habit(canvas, &mut pen, l, &sp, f);
    hadith(canvas, &mut pen, l, &sp);
}

/// X4 panel planes for the screen: its inks land on the four tones.
pub fn planes(canvas: &Canvas) -> Planes {
    Planes::from_tones(canvas.width, canvas.height, &to_tones(canvas, &ToneCurve::default(), &ToneBands::default()))
}

/// 16-level luminance for the screen (the Kobo's panel).
pub fn gray16(canvas: &Canvas) -> Vec<u8> {
    to_gray(canvas, &ToneCurve::default(), 16)
}

// ------------------------------------------------------------------ parts

/// The star lattice behind the medallion, closed off by a double rule.
fn band(canvas: &mut Canvas, l: &Layout, sp: &Spots) {
    let (x0, y0, x1, y1) = sp.band;
    clock::lattice(canvas, &l.area, sp.band, sp.med.0);
    let (rule, thin, gap) = (l.px(2.4), l.px(1.2), l.px(2.0));
    if l.landscape {
        Path::rect(x1, y0, rule, y1 - y0).fill(canvas, BLACK, Mode::Over);
        Path::rect(x1 + rule + gap, y0, thin, y1 - y0).fill(canvas, BLACK, Mode::Over);
    } else {
        Path::rect(x0, y1, x1 - x0, rule).fill(canvas, BLACK, Mode::Over);
        Path::rect(x0, y1 + rule + gap, x1 - x0, thin).fill(canvas, BLACK, Mode::Over);
    }
}

/// The medallion: a rim like the clock's arch (black rule, light band of
/// white stars, thin rule), the ring of juz, and the khatam inside.
fn medallion(canvas: &mut Canvas, pen: &mut Pen<'_>, l: &Layout, sp: &Spots, f: &Facts, hero: Hero) {
    let (cx, cy, r) = sp.med;
    let (rule, thin, rim) = (l.px(2.4), l.px(1.2), l.px(12.0));
    // A margin of paper, so the lattice stops short of the rim.
    Path::circle(cx, cy, r + l.px(5.0)).fill(canvas, 0, Mode::Over);
    Path::circle(cx, cy, r).fill(canvas, BLACK, Mode::Over);
    Path::circle(cx, cy, r - rule).fill(canvas, LIGHT, Mode::Over);
    Path::circle(cx, cy, r - rim + thin).fill(canvas, BLACK, Mode::Over);
    Path::circle(cx, cy, r - rim).fill(canvas, 0, Mode::Over);
    let band = rim - rule - thin;
    let mid = r - rule - band / 2.0;
    let n = libm::roundf(TAU * mid / (band * 1.9)).max(8.0) as usize;
    for i in 0..n {
        let t = TAU * i as f32 / n as f32;
        let (s, c) = libm::sincosf(t);
        vector::star8(cx + mid * c, cy + mid * s, band * 0.42, t).fill(canvas, 0, Mode::Over);
    }

    let ro = r - rim - l.px(7.0);
    let ri = ro - l.px(15.0);
    ring(canvas, l, (cx, cy, ri, ro), f, hero);

    // Inside the ring: the title, the share read, a label.
    let room = ri - l.px(6.0);
    let label_size = l.px(11.5);
    match hero {
        Hero::Khatam(k) => {
            title(canvas, pen, "kh.ar", l.px(32.0), cx, cy - room * 0.42);
            big_number(canvas, pen, percent(k.done()), true, cx, cy + room * 0.30, l.px(62.0), room);
            let label = format!("JUZ {} OF 30", juz_of(k.next, &f.juz));
            centred(canvas, &label, cx, cy + room * 0.44, label_size, DARK);
        }
        Hero::Done => {
            title(canvas, pen, "kh.done.ar", l.px(30.0), cx, cy - room * 0.42);
            big_number(canvas, pen, 100, true, cx, cy + room * 0.30, l.px(62.0), room);
            centred(canvas, "KHATAM COMPLETE", cx, cy + room * 0.44, label_size, DARK);
        }
        Hero::Begin => {
            title(canvas, pen, "kh.read.ar", l.px(70.0), cx, cy + room * 0.16);
            centred(canvas, "BEGIN A KHATAM", cx, cy + room * 0.44, label_size, DARK);
        }
    }
}

/// Width of the outline of a hollow (unread) part.
fn stroke(l: &Layout) -> f32 {
    l.px(1.5)
}

/// The ring of the 30 juz from the top, clockwise: read ones black, the
/// current one black as far as it is read, the rest hollow. (Hollow, not
/// gray: the X4 Pro's light gray is 81 % ink, too close to black to tell
/// read from unread.)
fn ring(canvas: &mut Canvas, l: &Layout, (cx, cy, ri, ro): (f32, f32, f32, f32), f: &Facts, hero: Hero) {
    let step = TAU / 30.0;
    let gap = l.px(2.6);
    let t = stroke(l);
    for j in 1..=30u8 {
        let t0 = -QUARTER + (j - 1) as f32 * step;
        let t1 = t0 + step;
        let done = match hero {
            Hero::Done => 1.0,
            Hero::Begin => 0.0,
            Hero::Khatam(k) => juz_read(k, j, &f.juz),
        };
        sector(cx, cy, ri, ro, t0, t1, gap, gap).fill(canvas, BLACK, Mode::Over);
        if done >= 1.0 {
            continue;
        }
        sector(cx, cy, ri + t, ro - t, t0, t1, gap + 2.0 * t, gap + 2.0 * t).fill(canvas, 0, Mode::Over);
        let tm = t0 + step * done;
        // A sliver too thin to see is left out.
        if done > 0.0 && (tm - t0) * ro > gap + l.px(1.5) {
            sector(cx, cy, ri, ro, t0, tm, gap, 0.0).fill(canvas, BLACK, Mode::Over);
        }
    }
}

/// Share of juz `j` behind the khatam's next page.
fn juz_read(k: Khatam, j: u8, juz: &[u16; 30]) -> f32 {
    let (first, last) = juz_pages(j, juz);
    let n = (last - first + 1) as i32;
    (k.next as i32 - first as i32).clamp(0, n) as f32 / n as f32
}

/// An annular sector from angle `t0` to `t1`, with gaps of constant width
/// (`g0` at the start, `g1` at the end) between neighbours.
#[allow(clippy::too_many_arguments)]
fn sector(cx: f32, cy: f32, ri: f32, ro: f32, t0: f32, t1: f32, g0: f32, g1: f32) -> Path {
    let mut p = Path::new();
    p.arc(cx, cy, ro, t0 + g0 / 2.0 / ro, t1 - g1 / 2.0 / ro);
    p.arc(cx, cy, ri, t1 - g1 / 2.0 / ri, t0 + g0 / 2.0 / ri);
    p.close();
    p
}

/// The khatam's place and the current juz as a bar, beside the day's goal
/// when there is one; after a khatam, how long it took; with none, how to
/// begin one.
fn place(canvas: &mut Canvas, l: &Layout, sp: &Spots, f: &Facts, hero: Hero) {
    let (x0, x1) = sp.col;
    let cx = (x0 + x1) / 2.0;
    let s = &f.summary;
    let (small, label) = (l.px(13.0), l.px(15.5));
    match hero {
        Hero::Khatam(k) => {
            let mut line = String::new();
            if s.completed > 0 {
                line.push_str(&format!("{} khatam  \u{b7}  ", ordinal(s.completed as u32 + 1)));
            }
            if let Some(name) = &f.surah {
                line.push_str(name);
                line.push_str(", ");
            }
            line.push_str(&format!("page {} of 604", k.next));
            centred(canvas, &fit(&line, small, x1 - x0), cx, sp.place, small, DARK);
            let j = juz_of(k.next, &f.juz);
            let (_, last) = juz_pages(j, &f.juz);
            let left = (last + 1).saturating_sub(k.next).max(1);
            match (s.goal as u32, s.khatam_today(), s.today) {
                (goal, Some(done), Some(today)) if goal > 0 => {
                    // Two bars side by side: the day's goal, the juz.
                    let gap = l.px(26.0);
                    let w = (x1 - x0 - gap) / 2.0;
                    let day = if f.live {
                        String::from("TODAY'S GOAL")
                    } else {
                        let wd = crate::time::weekday_from_days(today as i64) as usize;
                        format!("{}'S GOAL", crate::time::WEEKDAYS_EN[wd].to_uppercase())
                    };
                    let value = if done >= goal { format!("Done, {}", pages(done)) } else { format!("{done} of {goal} pages") };
                    column(canvas, l, x0, w, sp.juz, &day, &value, done as f32 / goal as f32);
                    let juz = format!("JUZ {j}");
                    column(canvas, l, x0 + w + gap, w, sp.juz, &juz, &format!("{} to go", pages(left as u32)), juz_read(k, j, &f.juz));
                }
                _ => {
                    centred(canvas, &format!("{} to finish Juz {j}", pages(left as u32)), cx, sp.juz, label, BLACK);
                    bar(canvas, l, x0 + l.px(26.0), x1 - l.px(26.0), sp.juz + label + l.px(9.0), juz_read(k, j, &f.juz));
                }
            }
        }
        Hero::Done => {
            let n = s.completed.max(1) as u32;
            let mut line = format!("Your {} khatam", ordinal(n));
            if let Some((_, Some(days))) = s.last_done {
                line.push_str(&format!(", read in {} {}", thousands(days as u32), if days == 1 { "day" } else { "days" }));
            }
            centred(canvas, &line, cx, sp.place, small, DARK);
            centred(canvas, "May Allah accept it from you", cx, sp.juz, label, BLACK);
            bar(canvas, l, x0 + l.px(26.0), x1 - l.px(26.0), sp.juz + label + l.px(9.0), 1.0);
        }
        Hero::Begin => {
            centred(canvas, "Open Al-Fatiha and read on:", cx, sp.place, small, DARK);
            centred(canvas, "your khatam and its pace will show here", cx, sp.place + small * 1.5, small, DARK);
        }
    }
}

/// A bar with its heading over it, in a column `w` wide from `x`: a small
/// title, the value, the bar.
#[allow(clippy::too_many_arguments)]
fn column(canvas: &mut Canvas, l: &Layout, x: f32, w: f32, top: f32, title: &str, value: &str, done: f32) {
    let cx = x + w / 2.0;
    let (t, v) = (l.px(10.5), l.px(14.5));
    centred(canvas, &fit(title, t, w), cx, top - l.px(2.0), t, DARK);
    centred(canvas, &fit(value, v, w), cx, top + l.px(12.0), v, BLACK);
    bar(canvas, l, x + l.px(4.0), x + w - l.px(4.0), top + l.px(12.0) + v + l.px(7.0), done);
}

/// A progress bar: a hollow track with round ends, black as far as `done`.
fn bar(canvas: &mut Canvas, l: &Layout, x0: f32, x1: f32, y: f32, done: f32) {
    let (h, t) = (l.px(10.0), stroke(l));
    capsule(x0, y, x1 - x0, h).fill(canvas, BLACK, Mode::Over);
    capsule(x0 + t, y + t, x1 - x0 - 2.0 * t, h - 2.0 * t).fill(canvas, 0, Mode::Over);
    if done > 0.0 {
        capsule(x0, y, ((x1 - x0) * done.min(1.0)).max(h), h).fill(canvas, BLACK, Mode::Over);
    }
}

/// A rectangle with half-round ends.
fn capsule(x: f32, y: f32, w: f32, h: f32) -> Path {
    let r = h / 2.0;
    let mut p = Path::new();
    p.arc(x + r, y + r, r, QUARTER, 3.0 * QUARTER);
    p.arc(x + w - r, y + r, r, -QUARTER, QUARTER);
    p.close();
    p
}

/// When the khatam will be complete: a line on the pace, the date, the
/// Hijri date. A new khatam (none in progress) is reckoned from today.
fn projection(canvas: &mut Canvas, pen: &mut Pen<'_>, l: &Layout, sp: &Spots, f: &Facts, hero: Hero) {
    let (x0, x1) = sp.col;
    let cx = (x0 + x1) / 2.0;
    let s = &f.summary;
    let size = l.px(13.5);
    let Some(today) = s.today else {
        let lines = ["Your pace and the day you will finish", "show once the clock is set:", "Menu, Wi-Fi & updates"];
        let top = sp.date - l.px(40.0);
        for (i, line) in lines.iter().enumerate() {
            centred(canvas, line, cx, top + i as f32 * size * 1.5, size, DARK);
        }
        return;
    };
    // The daily goal, when there is one, is the pace the date is set by.
    let goal = (s.goal > 0).then_some(s.goal as f32);
    let (lead, finish) = match hero {
        Hero::Khatam(k) => match (goal, s.pace) {
            (Some(g), _) => (format!("Keeping {} you will finish on", per_day(g)), s.finish(g, k.left())),
            (None, Some(p)) => (format!("At {} you will finish on", per_day(p)), s.finish(p, k.left())),
            (None, None) => {
                let p = suggest(k.left()) as f32;
                (format!("Read {} and you will finish on", per_day(p)), s.finish(p, k.left()))
            }
        },
        Hero::Done => {
            let p = goal.or(s.pace_all).unwrap_or(5.0);
            (format!("At {} your next khatam ends on", per_day(p)), s.finish_new(p))
        }
        Hero::Begin => {
            let p = goal.or(s.pace_all).unwrap_or(5.0);
            (format!("Begin today and at {} finish on", per_day(p)), s.finish_new(p))
        }
    };
    let Some(day) = finish else {
        centred(canvas, "Every page you read brings it closer.", cx, sp.date - l.px(24.0), size, DARK);
        return;
    };
    let lines = wrap(&lead, size, x1 - x0);
    let line_h = size * 1.45;
    let top = sp.date - l.px(44.0) - (lines.len() as f32 - 1.0) * line_h;
    for (i, line) in lines.iter().enumerate() {
        centred(canvas, line, cx, top + i as f32 * line_h, size, DARK);
    }
    let this_year = crate::time::civil_from_days(today as i64).year;
    date(canvas, pen, day, this_year, l.px(27.0), cx, sp.date, x1 - x0);
    hijri(canvas, pen, day, f.hijri_adjust, l.px(15.5), cx, sp.date + l.px(24.0));
}

/// The streak (or the days read this week) beside the last seven days as
/// bars, then the week's pages; without the clock, the totals.
fn habit(canvas: &mut Canvas, pen: &mut Pen<'_>, l: &Layout, sp: &Spots, f: &Facts) {
    let s = &f.summary;
    let (x0, x1) = sp.col;
    let base = sp.chart;
    let left_w = l.px(116.0);
    let lx = x0 + left_w / 2.0;
    let label = l.px(11.0);
    let num_base = base - l.px(20.0);
    if s.today.is_none() {
        // No days without the date: what is known for good. Khatams once
        // there are some, else the juz behind the khatam in progress.
        let juz_done = s.khatam.map_or(0, |k| (1..=30u8).filter(|&j| juz_read(k, j, &f.juz) >= 1.0).count() as u32);
        let second = if s.completed > 0 {
            Some((s.completed as u32, if s.completed == 1 { "KHATAM COMPLETED" } else { "KHATAMS COMPLETED" }))
        } else if juz_done > 0 {
            Some((juz_done, "JUZ READ"))
        } else {
            None
        };
        let mid = (x0 + x1) / 2.0;
        match second {
            Some((n, what)) => {
                stat(canvas, pen, l, s.total, "PAGES READ", mid - (x1 - x0) / 4.0, num_base);
                stat(canvas, pen, l, n, what, mid + (x1 - x0) / 4.0, num_base);
            }
            None => stat(canvas, pen, l, s.total, "PAGES READ", mid, num_base),
        }
        return;
    }
    // The run of days, else the days read this week, else the best run.
    let days = s.week_days();
    let shown = if s.streak >= 2 {
        Some((s.streak as u32, "DAYS IN A ROW"))
    } else if days >= 1 {
        Some((days, if days == 1 { "DAY THIS WEEK" } else { "DAYS THIS WEEK" }))
    } else if s.best_streak >= 2 {
        Some((s.best_streak as u32, "YOUR BEST STREAK"))
    } else {
        None
    };
    match shown {
        Some((n, what)) => {
            stat(canvas, pen, l, n, what, lx, num_base);
            // A record to beat, or the news that this is one.
            if s.streak >= 2 {
                let note = if s.streak >= s.best_streak { String::from("YOUR BEST YET") } else { format!("BEST {}", s.best_streak) };
                centred(canvas, &note, lx, num_base + l.px(21.0), l.px(9.5), DARK);
            }
        }
        None => {
            vector::star8(lx, num_base - l.px(16.0), l.px(15.0), 0.0).fill(canvas, DARK, Mode::Over);
            vector::star8(lx, num_base - l.px(16.0), l.px(6.0), core::f32::consts::PI / 8.0).fill(canvas, 0, Mode::Over);
            centred(canvas, "A PAGE A DAY", lx, num_base + l.px(6.0), label, DARK);
        }
    }
    chart(canvas, l, x0 + left_w + l.px(8.0), x1, base, &s.week, if s.khatam.is_some() { s.goal } else { 0 });

    let (k, o) = s.week_pages();
    // With a goal, the days it was met; the khatam's pages and review apart.
    let met = s.week.iter().filter(|d| s.goal > 0 && d.khatam >= s.goal).count();
    let line = match (k + o, s.khatam.is_some() && k > 0, o) {
        (0, _, _) if s.total > 0 => format!("{} read in all", pages(s.total)),
        (0, _, _) => String::from("Every page you read shows here"),
        (_, true, o) if s.goal > 0 && o > 0 => format!("Goal met {met} of 7 days; {k} khatam, {o} review"),
        (_, true, _) if s.goal > 0 => format!("Goal met {met} of 7 days; {} of your khatam", pages(k)),
        (n, true, 0) => format!("{} of your khatam in 7 days", pages(n)),
        (n, true, o) => format!("{} in 7 days: {k} khatam, {o} review", pages(n)),
        (n, false, _) => format!("{} read in 7 days", pages(n)),
    };
    centred(canvas, &fit(&line, l.px(13.0), x1 - x0), (x0 + x1) / 2.0, sp.week, l.px(13.0), DARK);
}

/// A large number over a small label, centred on `cx`.
fn stat(canvas: &mut Canvas, pen: &mut Pen<'_>, l: &Layout, n: u32, label: &str, cx: f32, baseline: f32) {
    let runs = pen.number("big", n, 1);
    pen.centred(canvas, &runs, l.px(46.0), 0.02, cx, baseline, BLACK);
    centred(canvas, label, cx, baseline + l.px(6.0), l.px(11.0), DARK);
}

/// Pages read on each of the last seven days, today on the right: the
/// khatam's pages black at the foot of each bar, others hollow above them
/// (all black in a week without khatam pages: nothing to tell apart); the
/// count over the bar and the weekday under it (today's in black). A
/// dashed line marks the daily `goal` (khatam pages; 0: none), which a
/// day's black reaches when it was met.
#[allow(clippy::too_many_arguments)]
fn chart(canvas: &mut Canvas, l: &Layout, x0: f32, x1: f32, base: f32, week: &[crate::progress::DayCount], goal: u16) {
    if week.is_empty() {
        return;
    }
    let split = week.iter().any(|d| d.khatam > 0);
    let n = week.len() as f32;
    let cw = (x1 - x0) / n;
    let bw = (cw * 0.48).min(l.px(26.0));
    let hmax = l.px(52.0);
    let top = week.iter().map(|d| d.pages()).max().unwrap_or(0).max(goal as u32).max(5) as f32;
    let (label, letter) = (l.px(10.5), l.px(11.0));
    let rule = l.px(1.2);
    Path::rect(x0, base, x1 - x0, rule).fill(canvas, DARK, Mode::Over);
    if goal > 0 {
        // Under the bars: it shows between them.
        let y = base - goal as f32 / top * hmax;
        let (dash, space) = (l.px(5.0), l.px(3.5));
        let mut x = x0;
        while x < x1 {
            Path::rect(x, y - rule / 2.0, dash.min(x1 - x), rule).fill(canvas, DARK, Mode::Over);
            x += dash + space;
        }
    }
    for (i, d) in week.iter().enumerate() {
        let cx = x0 + cw * (i as f32 + 0.5);
        let bx = cx - bw / 2.0;
        let hk = d.khatam as f32 / top * hmax;
        let ho = d.other as f32 / top * hmax;
        // Even a page shows as a bar.
        let min = l.px(3.0);
        let (hk, ho) = match (d.khatam > 0, d.other > 0) {
            (true, true) => (hk.max(min), ho.max(min)),
            (true, false) => (hk.max(min), 0.0),
            (false, true) => (0.0, ho.max(min)),
            _ => (0.0, 0.0),
        };
        if hk > 0.0 {
            Path::rect(bx, base - hk, bw, hk).fill(canvas, BLACK, Mode::Over);
        }
        if ho > 0.0 {
            // Hollow, like the unread juz: an outline on the khatam's black.
            let y = base - hk - ho;
            Path::rect(bx, y, bw, ho).fill(canvas, BLACK, Mode::Over);
            let t = stroke(l);
            let inner = ho - if hk > 0.0 { t } else { 2.0 * t };
            if split && inner > 0.5 && bw > 2.0 * t {
                Path::rect(bx + t, y + t, bw - 2.0 * t, inner).fill(canvas, 0, Mode::Over);
            }
        }
        if d.pages() > 0 {
            // On paper: the goal's dashes stop short of the count.
            let n = format!("{}", d.pages());
            let (w, y) = (uifont::text_width_px(&n, label), base - hk - ho - label - l.px(5.0));
            Path::rect(cx - w / 2.0 - l.px(2.0), y - l.px(1.0), w + l.px(4.0), label + l.px(3.0)).fill(canvas, 0, Mode::Over);
            centred(canvas, &n, cx, y, label, DARK);
        }
        let wd = crate::time::weekday_from_days(d.day as i64) as usize;
        let today = i + 1 == week.len();
        let letter_s = &"SMTWTFS"[wd..wd + 1];
        centred(canvas, letter_s, cx, base + l.px(6.0), letter, if today { BLACK } else { DARK });
        if today {
            let w = uifont::text_width_px(letter_s, letter) + l.px(4.0);
            Path::rect(cx - w / 2.0, base + l.px(9.0) + letter, w, l.px(1.6)).fill(canvas, BLACK, Mode::Over);
        }
    }
}

/// The hadith: the Arabic, then the English on two lines with its source.
fn hadith(canvas: &mut Canvas, pen: &mut Pen<'_>, l: &Layout, sp: &Spots) {
    let cx = (sp.col.0 + sp.col.1) / 2.0;
    let ar = pen.runs(&["hd.ar"]);
    let (x0, x1) = pen.centred(canvas, &ar, l.px(22.0), 0.0, cx, sp.hadith, BLACK);
    let sy = sp.hadith - l.px(7.0);
    for x in [x0 - l.px(14.0), x1 + l.px(14.0)] {
        vector::star8(x, sy, l.px(4.5), 0.0).fill(canvas, DARK, Mode::Over);
    }
    let en = l.px(12.5);
    let one = pen.runs(&["hd.en.1"]);
    pen.centred(canvas, &one, en, 0.0, cx, sp.hadith + l.px(21.0), DARK);
    let two = pen.runs(&["hd.en.2", "hd.src"]);
    if two.len() == 2 {
        // The source after the text, smaller.
        let src = l.px(10.5);
        let upem = pen.a.units_per_em();
        let (w2, ws) = (two[0].advance as f32 / upem * en, two[1].advance as f32 / upem * src);
        let gap = l.px(8.0);
        let x = cx - (w2 + gap + ws) / 2.0;
        let y = sp.hadith + l.px(37.0);
        let after = pen.left(canvas, &two[..1], en, 0.0, x, y, DARK);
        pen.left(canvas, &two[1..], src, 0.0, after + gap, y, DARK);
    }
}

// ------------------------------------------------------------ type helpers

/// A title in the clock's type, centred, shrunk to fit if need be.
fn title(canvas: &mut Canvas, pen: &mut Pen<'_>, key: &str, em: f32, cx: f32, baseline: f32) {
    let runs = pen.runs(&[key]);
    pen.centred(canvas, &runs, em, 0.0, cx, baseline, BLACK);
}

/// A number in the large bold numerals, with "%" when `pct`, centred on
/// `cx` and no wider than the ring's opening at that height.
#[allow(clippy::too_many_arguments)]
fn big_number(canvas: &mut Canvas, pen: &mut Pen<'_>, n: u32, pct: bool, cx: f32, baseline: f32, em: f32, room: f32) {
    let mut runs = pen.number("big", n, 1);
    if pct {
        runs.extend(pen.run("big.pct"));
    }
    let max_w = room * 1.55;
    let w = pen.width(&runs, 0.02);
    let em = if w * em > max_w { max_w / w } else { em };
    pen.centred(canvas, &runs, em, 0.02, cx, baseline, BLACK);
}

/// "Friday 18 December" (and the year when it is not this one).
#[allow(clippy::too_many_arguments)]
fn date(canvas: &mut Canvas, pen: &mut Pen<'_>, day: Day, this_year: i32, em: f32, cx: f32, baseline: f32, max_w: f32) {
    let d = crate::time::civil_from_days(day as i64);
    let wd = crate::time::weekday_from_days(day as i64);
    let mut runs: Vec<Run<'_>> = pen.runs(&[&format!("wd.en.{wd}")]);
    let n_wd = runs.len();
    let day_n = pen.number("num", d.day as u32, 1);
    let n_day = day_n.len();
    runs.extend(day_n);
    runs.extend(pen.run(&format!("gm.en.{}", d.month)));
    let mut groups = alloc::vec![n_wd, n_day, 1];
    if d.year != this_year {
        let y = pen.number("num", d.year.max(0) as u32, 1);
        groups.push(y.len());
        runs.extend(y);
    }
    let gaps = [0.28, 0.25, 0.25];
    let w = pen.width(&runs, 0.0) + 0.78;
    let em = if w * em > max_w { max_w / w } else { em };
    clock::draw_spaced(pen, canvas, &runs, &groups, &gaps, em, cx, baseline, BLACK);
}

/// "6 Jumādā al-Ākhirah 1448 AH", as on the clock.
#[allow(clippy::too_many_arguments)]
fn hijri(canvas: &mut Canvas, pen: &mut Pen<'_>, day: Day, adjust: i8, em: f32, cx: f32, baseline: f32) {
    let h = crate::hijri::from_days_adjusted(day as i64, adjust);
    let mut runs = pen.number("num", h.day as u32, 1);
    let n_day = runs.len();
    runs.extend(pen.run(&format!("hm.en.{}", h.month)));
    let year = pen.number("num", h.year as u32, 1);
    let n_year = year.len();
    runs.extend(year);
    runs.extend(pen.run("ah.en"));
    clock::draw_spaced(pen, canvas, &runs, &[n_day, 1, n_year, 1], &[0.25, 0.25, 0.25], em, cx, baseline, DARK);
}

/// UI-font text centred on `cx`, the top of its box at `top`.
fn centred(canvas: &mut Canvas, text: &str, cx: f32, top: f32, size: f32, ink: u8) {
    let w = uifont::text_width_px(text, size);
    uifont::draw_text_px(canvas, text, libm::roundf(cx - w / 2.0), libm::roundf(top), size, ink);
}

/// `text` cut with "..." to `max_w` pixels.
fn fit(text: &str, size: f32, max_w: f32) -> String {
    if uifont::text_width_px(text, size) <= max_w {
        return String::from(text);
    }
    let mut out = String::new();
    for c in text.chars() {
        out.push(c);
        if uifont::text_width_px(&out, size) + uifont::text_width_px("...", size) > max_w {
            out.pop();
            break;
        }
    }
    let keep = out.trim_end().len();
    out.truncate(keep);
    out.push_str("...");
    out
}

/// Word-wrap `text` to lines of at most `max_w` pixels; two lines are
/// balanced, so no word is left alone on the second.
fn wrap(text: &str, size: f32, max_w: f32) -> Vec<String> {
    let lines = wrap_greedy(text, size, max_w);
    if lines.len() != 2 {
        return lines;
    }
    let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
    let mut best: Option<(f32, usize)> = None;
    for k in 1..words.len() {
        let (a, b) = (words[..k].join(" "), words[k..].join(" "));
        let w = uifont::text_width_px(&a, size).max(uifont::text_width_px(&b, size));
        if w <= max_w && best.is_none_or(|(bw, _)| w < bw) {
            best = Some((w, k));
        }
    }
    match best {
        Some((_, k)) => alloc::vec![words[..k].join(" "), words[k..].join(" ")],
        None => lines,
    }
}

/// Word-wrap `text` greedily: as many words on a line as fit `max_w`.
fn wrap_greedy(text: &str, size: f32, max_w: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        let mut cand = line.clone();
        if !cand.is_empty() {
            cand.push(' ');
        }
        cand.push_str(word);
        if line.is_empty() || uifont::text_width_px(&cand, size) <= max_w {
            line = cand;
        } else {
            lines.push(core::mem::take(&mut line));
            line = String::from(word);
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

// ------------------------------------------------------------------ words

/// Whole percent read: at least 1 once a page is read, 99 until the last.
pub(crate) fn percent(done: u16) -> u32 {
    match done as u32 {
        0 => 0,
        d => (d * 100 / quran_pack::PAGE_COUNT as u32).max(1),
    }
}

/// "1 page", "8 pages", "1,240 pages".
pub(crate) fn pages(n: u32) -> String {
    if n == 1 { String::from("1 page") } else { format!("{} pages", thousands(n)) }
}

/// "9 pages a day", "a page a day", "a page every 3 days".
fn per_day(p: f32) -> String {
    if p >= 1.5 {
        format!("{} pages a day", libm::roundf(p) as u32)
    } else if p >= 0.75 {
        String::from("a page a day")
    } else {
        format!("a page every {} days", (libm::roundf(1.0 / p.max(0.01)) as u32).max(2))
    }
}

/// Pages a day to suggest when there is no pace (nothing read lately): the
/// rest in one go when it is short, else what finishes in about two
/// months, 5 to 20 a day; a gentle way back in.
fn suggest(left: u16) -> u16 {
    if left <= 10 { left.max(1) } else { left.div_ceil(60).clamp(5, 20) }
}

/// 1st, 2nd, 3rd, 4th, 11th, 12th, 13th, 21st…
fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{}{suffix}", thousands(n))
}

/// 1240 → "1,240".
fn thousands(n: u32) -> String {
    let digits = format!("{n}");
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress::{Progress, JUZ_FIRSTS};

    const D: Day = 20_395;

    fn facts(p: &Progress, today: Option<Day>) -> Facts {
        Facts { summary: p.summary(today), juz: JUZ_FIRSTS, surah: Some(String::from("Al-Kahf")), hijri_adjust: 0, celebrate: false, live: false }
    }

    fn states() -> Vec<(&'static str, Facts)> {
        let mut reading = Progress::default();
        reading.start_khatam(1, Some(D));
        for d in 0..9 {
            for _ in 0..12 {
                let next = reading.khatam.unwrap().next;
                reading.read(next, Some(D + d));
            }
            reading.read(590, Some(D + d));
        }
        let mut goal = reading.clone();
        goal.goal = 10;
        let mut done = Progress::default();
        done.start_khatam(604, Some(D));
        done.read(604, Some(D + 2));
        let fresh = Progress::default();
        let mut lapsed = reading.clone();
        lapsed.days.clear();
        alloc::vec![
            ("reading", facts(&reading, Some(D + 8))),
            ("goal", facts(&goal, Some(D + 8))),
            ("goal live", Facts { live: true, ..facts(&goal, Some(D + 9)) }),
            ("no clock", facts(&reading, None)),
            ("done", facts(&done, Some(D + 3))),
            ("fresh", facts(&fresh, Some(D))),
            ("lapsed", facts(&lapsed, Some(D + 30))),
        ]
    }

    #[test]
    fn draws_every_state_portrait_and_sideways_inside_the_bezel() {
        let a = crate::clock::assets::embedded().expect("clock.bin");
        let sizes = [
            (480u32, 800u32, Insets { top: 10, right: 8, bottom: 4, left: 8 }),
            (600, 800, Insets::default()),
            (800, 480, Insets { top: 8, right: 4, bottom: 8, left: 10 }),
        ];
        for (name, f) in states() {
            for (w, h, insets) in sizes {
                let l = Layout::new(w, h, insets);
                let mut c = Canvas::new(w as usize, h as usize);
                draw(&mut c, &a, &l, &f);
                assert!(c.data.iter().filter(|&&v| v > 200).count() > 10_000, "{name} {w}x{h} has ink");
                for y in 0..insets.top as usize {
                    assert!((0..w as usize).all(|x| c.get(x, y) == 0), "{name} {w}x{h}: row {y} is under the bezel");
                }
                for x in 0..insets.left as usize {
                    assert!((0..h as usize).all(|y| c.get(x, y) == 0), "{name} {w}x{h}: column {x} is under the bezel");
                }
            }
        }
    }

    #[test]
    fn the_ring_fills_juz_by_juz() {
        let k = Khatam { next: 293, started: None, from_start: true };
        assert_eq!(juz_read(k, 14, &JUZ_FIRSTS), 1.0);
        let (first, last) = juz_pages(15, &JUZ_FIRSTS);
        assert_eq!((first, last), (282, 301));
        assert!((juz_read(k, 15, &JUZ_FIRSTS) - 11.0 / 20.0).abs() < 1e-6);
        assert_eq!(juz_read(k, 16, &JUZ_FIRSTS), 0.0);
    }

    #[test]
    fn words() {
        assert_eq!((percent(0), percent(1), percent(302), percent(603), percent(604)), (0, 1, 50, 99, 100));
        assert_eq!((pages(1), pages(8), pages(1240)), (String::from("1 page"), String::from("8 pages"), String::from("1,240 pages")));
        assert_eq!(per_day(9.4), "9 pages a day");
        assert_eq!(per_day(1.0), "a page a day");
        assert_eq!(per_day(0.3), "a page every 3 days");
        assert_eq!((suggest(4), suggest(100), suggest(479), suggest(604)), (4, 5, 8, 11));
        let o: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 101, 111].iter().map(|&n| ordinal(n)).collect();
        assert_eq!(o, ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "101st", "111th"]);
        assert_eq!((thousands(7), thousands(1000), thousands(1234567)), (String::from("7"), String::from("1,000"), String::from("1,234,567")));
        let w = wrap("Begin today: at 5 pages a day you would finish on", 13.5, 300.0);
        assert!(w.len() == 2 && w.iter().all(|l| uifont::text_width_px(l, 13.5) <= 300.0), "{w:?}");
        assert!(w[1].split(' ').count() >= 3, "balanced: {w:?}");
    }
}
