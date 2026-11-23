//! Memorize: the screens over [`crate::hifz`].
//!
//! - **Memorize** (`Screen::Hifz`): today's plan (the lesson, the reviews
//!   due) and the ways in: the mountain, the list of parts, the lesson
//!   from class, the goal.
//! - **The mountain** (`Screen::HifzMap`): the set as a path climbed in
//!   learning order, each part a stone in the gray its freshness has
//!   ([`Shade`]); a set too big for that (the whole Quran) is drawn as its
//!   juz, each filling as its pages are memorized.
//! - **A part** (`Screen::HifzItem`): practise it, have it heard, say it
//!   was prayed with, start over. A part is a short surah, or a page of a
//!   long one ([`crate::hifz::Part`]).
//! - **Next goal** (`Screen::HifzTarget`): a near goal, a few surahs or
//!   pages (or the rest of the juz) by a day a few weeks off, where the
//!   deadline in Settings & goals is for the whole set. Reaching it is
//!   celebrated and leads to choosing the next.
//! - **Already memorized** (`Screen::HifzKnown`): the juz a learner knows
//!   from before, added to the reviews spread over the coming weeks.
//! - **Sessions** run on the reading screen itself, so the page is drawn,
//!   turned and cached as ever: [`Session`] hides the part's words (all of
//!   them, or all but each ayah's first) and each tap shows the next ayah
//!   to check; or a listener follows the full text and taps the words that
//!   slip. A band at the top says where the session is and ends it.
//! - Afterwards the learner grades the recitation (`Screen::HifzGrade`), or
//!   the listener stamps it memorized or not yet (`Screen::HifzStamp`); a
//!   stamp is celebrated full screen (`Screen::HifzCelebrate`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use quran_pack::{PackIndex, PageData, FONT_ID_HAFS, FONT_ID_ORNAMENTS, FONT_ID_SURAH_NAMES, NO_AYAH};
use ttf_parser::GlyphId;

use super::{Action, App, Confirm, Event, Keyboard, KeyboardPurpose, ListTap, MenuId, Screen, Ui, UI_ZOOM};
use crate::cache::GlyphCache;
use crate::canvas::Canvas;
use crate::fonts::FontSource;
use crate::hifz::{ayah_count, Catalog, Day, Entry, Grade, Hifz, Part, PartKey, Reward, Shade, Stage, Stretch, TargetStatus, WordRef, BUDGETS, REWARDS_KEPT, SETS, SHAKY_MISTAKES};
use crate::layout::{LayoutConfig, PageLayout};
use crate::time;
use crate::uifont;

/// Ink of the text around a session's part (other surahs, other ayat).
const FAINT: u8 = 60;
/// Ink of the line marking a hidden word's place.
const HIDDEN_LINE: u8 = 110;
/// A set of more parts than this is drawn as its juz on the mountain.
const MAP_PARTS: usize = 64;

/// What a session over the reading screen is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionKind {
    /// Read the part with everything else faint (learning a lesson).
    Read,
    /// Recite from memory: the words are hidden, each tap shows the next
    /// ayah to check against.
    Hidden,
    /// The same, with each ayah's first word showing as a prompt.
    FirstWords,
    /// A listener follows the full text and taps the words that slip.
    Listen,
}

/// A practice or listening session on the reading screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub surah: u8,
    pub kind: SessionKind,
    /// The ayat: `from..=to` of the surah (a part, or a lesson).
    pub from: u16,
    pub to: u16,
    /// Ayat from `from` shown in full so far (Hidden, FirstWords).
    pub shown: u16,
    /// Words caught (Listen), in the order caught.
    pub marks: Vec<WordRef>,
    /// The page the reader was on, to go back to afterwards.
    pub back_page: u16,
}

impl Session {
    /// Ayat in the session.
    fn total(&self) -> u16 {
        self.to - self.from + 1
    }

    /// Ayah `a` (of the surah) is in the session's ayat.
    fn covers(&self, a: u16) -> bool {
        (self.from..=self.to).contains(&a)
    }

    /// The session is over exactly part `p`.
    fn is_part(&self, p: &Part) -> bool {
        p.surah == self.surah && p.from == self.from && p.to == self.to
    }

    /// What the reading frame depends on.
    pub fn key(&self) -> SessionKey {
        // FNV-1a over the marks: frames differ when the marks do.
        let mut h: u32 = 0x811c_9dc5;
        for m in &self.marks {
            for b in m.ayah.to_le_bytes().into_iter().chain(m.word.to_le_bytes()) {
                h = (h ^ b as u32).wrapping_mul(0x0100_0193);
            }
        }
        SessionKey { surah: self.surah, kind: self.kind, from: self.from, to: self.to, shown: self.shown, marks: h }
    }
}

/// The part of [`super::FrameKey`] a session sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionKey {
    pub surah: u8,
    pub kind: SessionKind,
    pub from: u16,
    pub to: u16,
    pub shown: u16,
    pub marks: u32,
}

/// A word's ink on the page.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WordBox {
    /// Global ayah index and 1-based word.
    ayah: u16,
    word: u16,
    line: u8,
    x0: f32,
    x1: f32,
    top: f32,
    bottom: f32,
    /// Its baseline.
    base: f32,
}

/// The words of `layout`, from their glyphs' ink boxes (ayah-end markers
/// included, as their own words).
fn word_boxes(layout: &PageLayout, fonts: &dyn FontSource) -> Vec<WordBox> {
    let mut out: Vec<WordBox> = Vec::new();
    for g in &layout.glyphs {
        if g.ayah == NO_AYAH || g.word == 0 {
            continue;
        }
        let Some(bb) = fonts.face(g.font_id).and_then(|f| f.glyph_bounding_box(GlyphId(g.glyph_id))) else { continue };
        let (x0, x1) = (g.x + bb.x_min as f32 * g.scale, g.x + bb.x_max as f32 * g.scale);
        let (top, bottom) = (g.y - bb.y_max as f32 * g.scale, g.y - bb.y_min as f32 * g.scale);
        match out.iter_mut().rev().find(|w| w.ayah == g.ayah && w.word == g.word && w.line == g.line) {
            Some(w) => {
                w.x0 = w.x0.min(x0);
                w.x1 = w.x1.max(x1);
                w.top = w.top.min(top);
                w.bottom = w.bottom.max(bottom);
            }
            None => out.push(WordBox { ayah: g.ayah, word: g.word, line: g.line, x0, x1, top, bottom, base: g.y }),
        }
    }
    out
}

/// Surah and ayah (both 1-based) of a global ayah index.
fn surah_ayah(global: u16) -> Option<(u8, u16)> {
    quran_pack::ayah_number(global).map(|(s, a)| (s as u8, a))
}

/// An ayah-end marker's glyph (the ring and its digits).
fn is_marker(font_id: u16) -> bool {
    font_id == FONT_ID_ORNAMENTS || font_id == FONT_ID_HAFS
}

/// The screen is one of Memorize's (so its events and drawing are here).
fn is_hifz(screen: &Screen) -> bool {
    matches!(
        screen,
        Screen::Hifz { .. }
            | Screen::HifzMap
            | Screen::HifzSurahs { .. }
            | Screen::HifzItem { .. }
            | Screen::HifzLesson { .. }
            | Screen::HifzLessonPick { .. }
            | Screen::HifzGoal { .. }
            | Screen::HifzKnown { .. }
            | Screen::HifzGrade { .. }
            | Screen::HifzStamp { .. }
            | Screen::HifzCelebrate { .. }
            | Screen::HifzDone
            | Screen::HifzRewards { .. }
            | Screen::HifzSetup { .. }
            | Screen::HifzTarget { .. }
    )
}

/// The rows of the Memorize screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeRow {
    Lesson,
    Review(PartKey),
    /// No scheduled review: offer the library for optional practice.
    Done,
    Map,
    Surahs,
    SetLesson,
    /// The near goal.
    Target,
    Goal,
    /// The setup guide.
    Setup,
}

/// The rows of a part's screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemRow {
    ReadLesson,
    TestLesson,
    KnowLesson,
    Recite,
    FirstWords,
    Read,
    Prayed,
    Listen,
    StartLearning,
    KnowIt,
    Reset,
}

/// The rows of the goal screen.
const GOAL_ROWS: [&str; 8] = ["What to memorize", "Finish by (optional)", "Daily review amount", "Practice days per week", "Reviews checked by", "Already memorized", "Name & rewards", "Sleep screen"];
/// Its rows by what they set.
const GOAL_SET: u8 = 0;
const GOAL_FINISH: u8 = 1;
const GOAL_BUDGET: u8 = 2;
const GOAL_WEEK: u8 = 3;
const GOAL_CHECK: u8 = 4;
const GOAL_KNOWN: u8 = 5;
const GOAL_REWARDS: u8 = 6;
const GOAL_SLEEP: u8 = 7;

/// The setup guide's steps, a question each.
const SETUP_SET: u8 = 0;
const SETUP_KNOWN: u8 = 1;
const SETUP_FINISH: u8 = 2;
const SETUP_BUDGET: u8 = 3;
const SETUP_WEEK: u8 = 4;
const SETUP_CHECK: u8 = 5;
const SETUP_DONE: u8 = 6;
/// Months to the goal the guide offers (0: no deadline).
const SETUP_MONTHS: [i32; 6] = [0, 3, 6, 12, 18, 24];
/// Reviews a day the guide offers, in quarter pages.
const SETUP_BUDGETS: [u16; 6] = [2, 4, 8, 20, 40, 80];
/// Days a week the guide offers.
const SETUP_DAYS: [u8; 5] = [3, 4, 5, 6, 7];
/// Months to the goal offered, in turn (0: no goal).
const GOAL_MONTHS: [i32; 10] = [0, 1, 2, 3, 4, 6, 9, 12, 18, 24];

/// Days to a near goal, and what each is called; [`target_days`] offers
/// the ones that suit a stretch.
const TARGET_DAYS: [(i32, &str); 10] = [(7, "1 week"), (14, "2 weeks"), (21, "3 weeks"), (30, "1 month"), (42, "6 weeks"), (61, "2 months"), (91, "3 months"), (183, "6 months"), (274, "9 months"), (365, "1 year")];
/// The most of them offered at once (a screen of rows and its notes).
const TARGET_DAYS_SHOWN: usize = 8;
/// Days a page a near goal's "by when" opens on: a gentle pace, there to
/// be changed.
const TARGET_DAYS_A_PAGE: f32 = 14.0;
/// The slowest pace offered, in days a page, and the fastest, in pages a
/// week: three surahs are not offered six months, nor a juz one week.
const TARGET_SLOWEST: f32 = 42.0;
const TARGET_FASTEST: f32 = 14.0;

/// The days to offer for a stretch of `pages` pages: those between the
/// fastest and the slowest pace (the first three weeks always, however
/// short the stretch), the longer ones kept when there are too many.
fn target_days(pages: f32) -> Vec<(i32, &'static str)> {
    let longest = (pages * TARGET_SLOWEST).max(21.0);
    let mut days: Vec<(i32, &'static str)> = TARGET_DAYS.iter().copied().filter(|&(d, _)| d as f32 <= longest && pages * 7.0 / d as f32 <= TARGET_FASTEST).collect();
    let extra = days.len().saturating_sub(TARGET_DAYS_SHOWN);
    days.drain(..extra);
    days
}

/// What a stretch of parts is counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    /// Whole surahs, each one.
    Surahs,
    /// Pages of long surahs, each one (whatever share of its page it has).
    Pages,
    /// Some of each: by their length in pages.
    Mixed,
}

impl Unit {
    /// What `parts` are counted in.
    fn of(parts: &[&Part]) -> Unit {
        if parts.iter().all(|p| p.whole()) {
            Unit::Surahs
        } else if parts.iter().all(|p| !p.whole()) {
            Unit::Pages
        } else {
            Unit::Mixed
        }
    }
}

/// The near goal as the screens word it.
struct TargetView {
    /// What reaching it is called: "Al-Fil", "Juz 30", "page 12".
    name: String,
    unit: Unit,
    end: Day,
    /// How it stands today (None without the clock).
    status: Option<TargetStatus>,
}

impl TargetView {
    /// "2 of 5 surahs", "3 of 20 pages".
    fn count(&self, s: &TargetStatus) -> String {
        let pages = |n: u32| if n == 1 { "page" } else { "pages" };
        match self.unit {
            Unit::Surahs => format!("{} of {} {}", s.parts, s.of, if s.of == 1 { "surah" } else { "surahs" }),
            Unit::Pages => format!("{} of {} {}", s.parts, s.of, pages(s.of as u32)),
            Unit::Mixed => {
                let total = (libm::roundf(s.pace.total) as u32).max(1);
                format!("{} of {total} {}", (libm::roundf(s.pace.done) as u32).min(total), pages(total))
            }
        }
    }

    /// One line on where it stands: reached, the day passed, or the day
    /// and the count. None without the clock.
    fn line(&self, today: Day) -> Option<String> {
        let s = self.status?;
        Some(if s.reached() {
            format!("Goal reached: {}", self.name)
        } else if s.pace.days_left < 0 {
            format!("Goal: {}, {}", self.name, self.count(&s))
        } else {
            format!("Goal: {} by {}, {}", self.name, short_date(self.end, today), self.count(&s))
        })
    }
}

/// What a row screen's event came to.
enum Picked {
    Row(u8),
    Back,
    Moved(Action),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StampRow {
    Stamp,
    NotYet,
    Discard,
}

/// A row of "Already memorized": a surah of a set of short surahs, or a
/// juz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Known {
    Surah(u8),
    Juz(u8),
}

/// A stone of the mountain: a part, or a whole juz of a big set.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stone {
    Part(Part),
    Juz(u8),
}

impl App {
    // ------------------------------------------------------------ helpers

    /// The page ayah `a` of surah `s` is on.
    fn ayah_page(idx: &PackIndex<'_>, s: u8, a: u16) -> Option<u16> {
        let rec = idx.surah(s as u16).ok()?;
        idx.ayah_idx(rec.first_ayah + a.saturating_sub(1)).ok().map(|x| x.page)
    }

    /// The surah's Latin name from the pack ("Al-Fil").
    fn surah_name(idx: &PackIndex<'_>, s: u8) -> String {
        idx.surah(s as u16).map(|r| r.name).unwrap_or_else(|_| format!("Surah {s}"))
    }

    /// A part as the screens name it: "Al-Fil", or "Al-Baqarah 6-16".
    fn part_name(idx: &PackIndex<'_>, p: &Part) -> String {
        if p.whole() {
            Self::surah_name(idx, p.surah)
        } else {
            format!("{} {}-{}", Self::surah_name(idx, p.surah), p.from, p.to)
        }
    }

    /// A recorded part by name, whether or not the catalog still has it.
    fn key_name(idx: &PackIndex<'_>, cat: &Catalog, k: PartKey) -> String {
        match cat.find(k) {
            Some(p) => Self::part_name(idx, p),
            None => format!("{} {}", Self::surah_name(idx, k.surah), k.from),
        }
    }

    /// The session's key for the reading frame: with the words to watch it
    /// outlines (`mask_session`), so a word noted since changes the frame.
    pub(super) fn session_key(&self) -> Option<SessionKey> {
        let s = self.session.as_ref()?;
        let mut k = s.key();
        let mut h = k.marks;
        for e in self.state.hifz.entries.iter().filter(|e| e.key.surah == s.surah) {
            for w in e.weak.iter().filter(|w| s.covers(w.ayah)) {
                for b in w.ayah.to_le_bytes().into_iter().chain(w.word.to_le_bytes()).chain([0xff]) {
                    h = (h ^ b as u32).wrapping_mul(0x0100_0193);
                }
            }
        }
        k.marks = h;
        Some(k)
    }

    /// A listening session is on the page: taps on words matter, and the
    /// frontend should turn them into [`Event::Word`] (see
    /// [`App::word_at`]).
    pub fn wants_words(&self) -> bool {
        self.screen == Screen::Reading && self.session.as_ref().is_some_and(|s| s.kind == SessionKind::Listen)
    }

    /// The word under (`x`, `y`) on `page` as an [`Event::Word`], when a
    /// word of the page is there (within a few pixels); `None` elsewhere,
    /// so the tap stays a tap.
    pub fn word_at(&self, page: &PageData<'_>, fonts: &dyn FontSource, x: u16, y: u16) -> Option<Event> {
        let cfg = self.layout_config();
        let layout = crate::layout::layout_page(page, fonts, &cfg).ok()?;
        let (x, y) = (x as f32, y as f32);
        let slack = cfg.line_pitch() * 0.15;
        let boxes = word_boxes(&layout, fonts);
        // Inside a word's box, else inside one grown a little (a word's
        // own box wins over a neighbour's grown one), else the nearest on
        // the line.
        let inside = |w: &&WordBox, m: f32| x >= w.x0 - m && x <= w.x1 + m && y >= w.top - m && y <= w.bottom + m;
        let hit = boxes.iter().find(|w| inside(w, 0.0)).or_else(|| boxes.iter().find(|w| inside(w, slack))).or_else(|| {
            boxes
                .iter()
                .filter(|w| (y - w.base).abs() < cfg.line_pitch() * 0.6)
                .min_by(|a, b| {
                    let d = |w: &WordBox| if x < w.x0 { w.x0 - x } else if x > w.x1 { x - w.x1 } else { 0.0 };
                    d(a).partial_cmp(&d(b)).unwrap_or(core::cmp::Ordering::Equal)
                })
                .filter(|w| x >= w.x0 - slack * 4.0 && x <= w.x1 + slack * 4.0)
        })?;
        Some(Event::Word { ayah: hit.ayah, word: hit.word })
    }

    // ------------------------------------------------------------ drawing on the page

    /// Apply the session to a laid-out page: other text faint, hidden
    /// words left out with a line where each was, caught words boxed.
    pub(super) fn mask_session(&self, layout: &mut PageLayout, fonts: &dyn FontSource, canvas: &mut Canvas) {
        let Some(s) = &self.session else { return };
        let boxes = word_boxes(layout, fonts);
        let mut hidden: Vec<(u16, u16)> = Vec::new();
        for g in layout.glyphs.iter_mut() {
            if g.ayah == NO_AYAH {
                continue;
            }
            let Some((su, a)) = surah_ayah(g.ayah) else { continue };
            if su != s.surah || !s.covers(a) {
                g.ink = g.ink.min(FAINT);
                continue;
            }
            let shown = match s.kind {
                SessionKind::Read | SessionKind::Listen => true,
                SessionKind::Hidden | SessionKind::FirstWords => a < s.from + s.shown,
            };
            if shown || is_marker(g.font_id) || (s.kind == SessionKind::FirstWords && g.word == 1) {
                continue;
            }
            g.ink = 0;
            if !hidden.contains(&(g.ayah, g.word)) {
                hidden.push((g.ayah, g.word));
            }
        }
        let pitch = layout.em_px.max(8.0);
        let thin = (pitch / 36.0).max(1.0) as i32;
        for w in boxes.iter().filter(|w| hidden.contains(&(w.ayah, w.word))) {
            canvas.fill_rect(w.x0 as i32, w.base as i32, (w.x1 - w.x0).max(1.0) as i32, thin, HIDDEN_LINE);
        }
        // The words to watch (slips a listener caught before), boxed thinly
        // wherever they show.
        let weak: Vec<WordRef> = self.state.hifz.entries.iter().filter(|e| e.key.surah == s.surah).flat_map(|e| e.weak.iter().copied()).collect();
        if !weak.is_empty() {
            let pad = (pitch * 0.08) as i32;
            for w in &boxes {
                let Some((su, a)) = surah_ayah(w.ayah) else { continue };
                let r = WordRef { ayah: a, word: w.word };
                if su != s.surah || !s.covers(a) || !weak.contains(&r) || hidden.contains(&(w.ayah, w.word)) || s.marks.contains(&r) {
                    continue;
                }
                canvas.stroke_rounded_rect(w.x0 as i32 - pad, w.top as i32 - pad, (w.x1 - w.x0) as i32 + 2 * pad, (w.bottom - w.top) as i32 + 2 * pad, pad * 2, 1, 255);
            }
        }
        if s.kind == SessionKind::Listen {
            let thick = (pitch / 24.0).max(2.0) as i32;
            for w in &boxes {
                let Some((su, a)) = surah_ayah(w.ayah) else { continue };
                if su == s.surah && s.marks.contains(&WordRef { ayah: a, word: w.word }) {
                    let pad = (pitch * 0.08) as i32;
                    let (x, y) = (w.x0 as i32 - pad, w.top as i32 - pad);
                    let (bw, bh) = ((w.x1 - w.x0) as i32 + 2 * pad, (w.bottom - w.top) as i32 + 2 * pad);
                    canvas.stroke_rounded_rect(x, y, bw, bh, pad * 2, thick, 255);
                }
            }
        }
    }

    /// The band at the top of a session's page: how to end it, where it
    /// is, what a tap does.
    pub(super) fn draw_session_band(&self, idx: &PackIndex<'_>, canvas: &mut Canvas, cfg: &LayoutConfig) {
        let Some(s) = &self.session else { return };
        let (x0, x1) = (cfg.inset_left as i32, (cfg.width - cfg.inset_right) as i32);
        let (y0, y1) = (cfg.inset_top as i32, cfg.text_top() as i32);
        if y1 - y0 < 10 {
            return;
        }
        canvas.fill_rect(x0, y0, x1 - x0, y1 - y0, 0);
        canvas.fill_rect(x0, y1 - 2, x1 - x0, 2, 255);
        let zoom = 2;
        let ty = (y0 + y1) / 2 - 7 * zoom as i32 / 2 - 1;
        let left = cfg.margin_left as i32 + 6;
        let end = if s.kind == SessionKind::Listen { "< DONE" } else { "< STOP" };
        uifont::draw_text(canvas, end, left, ty, zoom, 255);
        let name = Self::surah_name(idx, s.surah);
        let status = match s.kind {
            SessionKind::Read => format!("{name}, {}", ayah_range(s.from, s.to)),
            SessionKind::Hidden | SessionKind::FirstWords => format!("{name}: {} of {}", s.shown, s.total()),
            SessionKind::Listen => format!("{name}: {}", slips(s.marks.len())),
        };
        let hint = match s.kind {
            SessionKind::Read => "read it, then stop",
            SessionKind::Hidden | SessionKind::FirstWords if s.shown >= s.total() => "tap to finish",
            SessionKind::Hidden | SessionKind::FirstWords => "tap: next ayah",
            SessionKind::Listen => "tap a word that slips",
        };
        let right = (cfg.width - cfg.margin_right) as i32 - 6;
        let after_end = left + uifont::text_width(end, zoom) as i32 + 16;
        let hw = uifont::text_width(hint, zoom) as i32;
        let sw = uifont::text_width(&status, zoom) as i32;
        if after_end + sw + 16 + hw <= right {
            uifont::draw_text(canvas, hint, right - hw, ty, zoom, 200);
            let mid = (after_end + right - hw - 16) / 2;
            uifont::draw_text(canvas, &status, mid - sw / 2, ty, zoom, 255);
        } else {
            let shown = uifont::fit(&status, zoom, right - after_end);
            uifont::draw_text(canvas, &shown, after_end, ty, zoom, 255);
        }
    }

    // ------------------------------------------------------------ sessions

    /// Begin a session on ayat `from..=to` of `surah`: the reading screen on
    /// the first one's page, the reader's own page kept to come back to.
    fn start_session(&mut self, idx: &PackIndex<'_>, surah: u8, kind: SessionKind, from: u16, to: u16) -> Action {
        let back_page = self.session.as_ref().map_or(self.state.page, |s| s.back_page);
        self.session = Some(Session { surah, kind, from, to, shown: 0, marks: Vec::new(), back_page });
        self.zoom = None;
        self.screen = Screen::Reading;
        let page = Self::ayah_page(idx, surah, from).unwrap_or(self.state.page);
        // The reader's place goes on the places stack, as any jump's does:
        // a restart in the middle of a session (the X4 restarts at every
        // wake) still leaves it a tap away on the menu.
        if self.state.page == back_page {
            self.note_jump(page);
        }
        match self.go_to(page) {
            Action::Save => Action::Save,
            _ => Action::Redraw { full: true },
        }
    }

    /// End the session and go back to the page it began on; the screen is
    /// `next`.
    fn end_session(&mut self, next: Screen) -> Action {
        let back = self.session.take().map(|s| s.back_page);
        self.screen = next;
        if let Some(p) = back {
            self.go_to(p);
        }
        Action::Save
    }

    /// Events on a session's page; `None` leaves the event to the reading
    /// screen (page turns by swipe).
    pub(super) fn handle_session(&mut self, ev: Event, idx: &PackIndex<'_>) -> Option<Action> {
        let s = self.session.as_ref()?;
        let kind = s.kind;
        let band = |app: &App, y: u16| (y as f32) < app.layout_config().text_top();
        Some(match ev {
            Event::Tap { y, .. } | Event::DoubleTap { y, .. } if band(self, y) => self.finish_session(idx),
            Event::Menu | Event::Back | Event::Select => self.finish_session(idx),
            Event::Word { ayah, word } => match surah_ayah(ayah) {
                Some((su, a)) if kind == SessionKind::Listen && su == s.surah && s.covers(a) => {
                    let m = WordRef { ayah: a, word };
                    let s = self.session.as_mut()?;
                    match s.marks.iter().position(|x| *x == m) {
                        Some(i) => {
                            s.marks.remove(i);
                        }
                        None => s.marks.push(m),
                    }
                    Action::Redraw { full: false }
                }
                _ => Action::None,
            },
            Event::Tap { .. } | Event::DoubleTap { .. } | Event::Next => match kind {
                SessionKind::Hidden | SessionKind::FirstWords => self.reveal(idx, true),
                // Reading and listening: taps off the band do nothing (a
                // listener's taps on words come as Word events); Next turns.
                _ if ev == Event::Next => return None,
                _ => Action::None,
            },
            Event::Prev => match kind {
                SessionKind::Hidden | SessionKind::FirstWords => self.reveal(idx, false),
                _ => return None,
            },
            Event::Swipe { .. } | Event::Scroll { .. } => return None,
            _ => Action::None,
        })
    }

    /// Show the next ayah (or hide the last one shown), on its page.
    fn reveal(&mut self, idx: &PackIndex<'_>, forward: bool) -> Action {
        let Some(s) = self.session.as_mut() else { return Action::None };
        if forward {
            if s.shown >= s.total() {
                return self.finish_session(idx);
            }
            s.shown += 1;
        } else if s.shown > 0 {
            s.shown -= 1;
        } else {
            return Action::None;
        }
        // The page of the last ayah shown (to check it against), either way:
        // the same state shows the same page.
        let a = s.from + s.shown.max(1) - 1;
        let page = Self::ayah_page(idx, s.surah, a);
        match page {
            Some(p) if p != self.state.page => self.go_to(p),
            _ => Action::Redraw { full: false },
        }
    }

    /// The band, or the last tap: grade a recitation, stamp a listening,
    /// or (reading, or nothing shown yet) just go back to the part.
    fn finish_session(&mut self, idx: &PackIndex<'_>) -> Action {
        let Some(s) = &self.session else { return Action::None };
        let (surah, from) = (s.surah, s.from);
        match s.kind {
            SessionKind::Hidden | SessionKind::FirstWords if s.shown > 0 => {
                // The cursor starts on the middle answer, not the best one.
                self.screen = Screen::HifzGrade { cursor: 1 };
                Action::Redraw { full: true }
            }
            SessionKind::Listen => {
                // With more than a slip or two, "Not yet" is the answer
                // offered first.
                let many = s.marks.len() > SHAKY_MISTAKES;
                let rows = self.stamp_rows(&Catalog::from_pack(idx));
                let cursor = if many && rows.first().is_some_and(|r| r.0 == StampRow::Stamp) { 1 } else { 0 };
                self.screen = Screen::HifzStamp { cursor };
                Action::Redraw { full: true }
            }
            _ => self.end_session(Screen::HifzItem { surah, from, cursor: 0 }),
        }
    }

    // ------------------------------------------------------------ screens: events

    /// Events on the Memorize screens; `None` for every other screen.
    pub(super) fn handle_hifz(&mut self, ev: Event, idx: &PackIndex<'_>) -> Option<Action> {
        if !is_hifz(&self.screen) {
            return None;
        }
        let cat = Catalog::from_pack(idx);
        let screen = self.screen.clone();
        Some(match screen {
            Screen::Hifz { cursor } => {
                let rows = self.home_rows(&cat);
                match self.rows_event(ev, cursor, rows.len() as u8, |c| Screen::Hifz { cursor: c }) {
                    Picked::Row(r) => self.home_activate(idx, &cat, rows[r as usize]),
                    Picked::Back => self.back_to_menu(MenuId::Hifz),
                    Picked::Moved(a) => a,
                }
            }
            Screen::HifzMap => match ev {
                Event::Tap { x, y } => match self.stone_at(&cat, x, y) {
                    Some(Stone::Part(p)) => {
                        self.screen = Screen::HifzItem { surah: p.surah, from: p.from, cursor: 0 };
                        Action::Redraw { full: true }
                    }
                    Some(Stone::Juz(j)) => {
                        let at = self.list_parts(&cat, j).iter().position(|p| !self.state.hifz.record(p.key()).is_some_and(|e| e.stage.reviewed())).unwrap_or(0);
                        self.screen = Screen::HifzSurahs { cursor: at as u16, juz: j };
                        Action::Redraw { full: true }
                    }
                    None => self.back_home(&cat, HomeRow::Map),
                },
                Event::Bookmark => Action::None,
                _ => self.back_home(&cat, HomeRow::Map),
            },
            Screen::HifzSurahs { cursor, juz } => {
                let parts = self.list_parts(&cat, juz);
                let n = parts.len() as u16;
                let a = self.handle_list(
                    ev,
                    cursor,
                    n,
                    |app, i| {
                        let p = parts[i as usize];
                        app.screen = Screen::HifzItem { surah: p.surah, from: p.from, cursor: 0 };
                        Action::Redraw { full: false }
                    },
                    |c| Screen::HifzSurahs { cursor: c, juz },
                );
                if self.screen == Screen::Reading && a == (Action::Redraw { full: true }) {
                    // Back from the list goes to Memorize (or the mountain
                    // it was opened from), not the page.
                    if juz != 0 {
                        self.screen = Screen::HifzMap;
                        return Some(Action::Redraw { full: true });
                    }
                    return Some(self.back_home(&cat, HomeRow::Surahs));
                }
                a
            }
            Screen::HifzItem { surah, from, cursor } => {
                let Some(p) = cat.containing(surah, from).copied() else {
                    return Some(self.back_home(&cat, HomeRow::Surahs));
                };
                let rows = self.item_rows(&p);
                match self.rows_event(ev, cursor, rows.len() as u8, |c| Screen::HifzItem { surah, from, cursor: c }) {
                    Picked::Row(r) => self.item_activate(idx, &cat, &p, rows[r as usize].0),
                    Picked::Back => self.back_home(&cat, HomeRow::Surahs),
                    Picked::Moved(a) => a,
                }
            }
            Screen::HifzLessonPick { surah, from, to, field, cursor } => self.handle_lesson_picker(ev, &cat, surah, from, to, field, cursor),
            Screen::HifzLesson { surah, from, to, cursor } => self.handle_lesson(ev, &cat, surah, from, to, cursor),
            Screen::HifzGoal { cursor } if matches!(ev, Event::Next | Event::Prev) => self.goal_step(&cat, cursor, ev == Event::Next),
            Screen::HifzGoal { cursor } => match self.rows_event(ev, cursor, GOAL_ROWS.len() as u8, |c| Screen::HifzGoal { cursor: c }) {
                Picked::Row(r) => self.goal_step(&cat, r, !matches!(ev, Event::Tap { x, .. } if x < self.ui_cfg().width as u16 / 2)),
                Picked::Back => self.back_home(&cat, HomeRow::Goal),
                Picked::Moved(a) => a,
            },
            Screen::HifzRewards { cursor } => self.handle_rewards(ev, &cat, cursor),
            Screen::HifzSetup { step, cursor } => {
                let n = self.setup_rows(&cat, step).len() as u8;
                match self.rows_event(ev, cursor, n, |c| Screen::HifzSetup { step, cursor: c }) {
                    Picked::Row(r) => self.setup_pick(&cat, step, r),
                    Picked::Back => self.setup_back(&cat, step),
                    Picked::Moved(a) => a,
                }
            }
            Screen::HifzTarget { step, cursor, pick } => {
                let n = self.target_rows(idx, &cat, step, pick).len() as u8;
                match self.rows_event(ev, cursor, n, |c| Screen::HifzTarget { step, cursor: c, pick }) {
                    Picked::Row(r) => self.target_pick(&cat, step, pick, r),
                    Picked::Back if step == 0 => self.back_home(&cat, HomeRow::Target),
                    Picked::Back => {
                        self.screen = Screen::HifzTarget { step: 0, cursor: pick, pick: 0 };
                        Action::Redraw { full: false }
                    }
                    Picked::Moved(a) => a,
                }
            }
            Screen::HifzKnown { cursor, picked, setup } => self.handle_known(ev, &cat, cursor, picked, setup),
            Screen::HifzGrade { cursor } => match self.rows_event(ev, cursor, 4, |c| Screen::HifzGrade { cursor: c }) {
                Picked::Row(r) => self.grade(&cat, r),
                Picked::Back => self.grade(&cat, 3),
                Picked::Moved(a) => a,
            },
            Screen::HifzStamp { cursor } => {
                let rows = self.stamp_rows(&cat);
                match self.rows_event(ev, cursor, rows.len() as u8, |c| Screen::HifzStamp { cursor: c }) {
                    Picked::Row(r) => self.stamp(&cat, rows[r as usize].0),
                    Picked::Back => self.stamp(&cat, StampRow::Discard),
                    Picked::Moved(a) => a,
                }
            }
            Screen::HifzCelebrate { .. } | Screen::HifzDone => match ev {
                Event::Bookmark => Action::None,
                // The stamp that reached the near goal: on to the next one.
                _ if matches!(screen, Screen::HifzCelebrate { surah, from, .. } if self.target_reached_by(&cat, surah, from)) => {
                    self.screen = Screen::HifzTarget { step: 0, cursor: 0, pick: 0 };
                    Action::Redraw { full: true }
                }
                // The stamp was the day's last review: the day's end next.
                _ if matches!(screen, Screen::HifzCelebrate { day_done: true, .. }) => {
                    self.screen = Screen::HifzDone;
                    Action::Redraw { full: true }
                }
                _ => {
                    self.screen = Screen::Hifz { cursor: 0 };
                    Action::Redraw { full: true }
                }
            },
            _ => return None,
        })
    }

    /// Back to Memorize with the cursor on `row`.
    fn back_home(&mut self, cat: &Catalog, row: HomeRow) -> Action {
        let cursor = self.home_rows(cat).iter().position(|r| *r == row).unwrap_or(0) as u8;
        self.screen = Screen::Hifz { cursor };
        Action::Redraw { full: true }
    }

    /// The common events of a screen of `n` rows: move, pick, go back.
    fn rows_event(&mut self, ev: Event, cursor: u8, n: u8, mk: impl Fn(u8) -> Screen) -> Picked {
        let n = n.max(1);
        let cursor = cursor.min(n - 1);
        match ev {
            Event::Up | Event::Prev => {
                self.screen = mk((cursor + n - 1) % n);
                Picked::Moved(Action::Redraw { full: false })
            }
            Event::Down | Event::Next => {
                self.screen = mk((cursor + 1) % n);
                Picked::Moved(Action::Redraw { full: false })
            }
            Event::Tap { x, y } => match self.list_tap(cursor as u16, n as u16, x, y) {
                ListTap::Title => Picked::Back,
                ListTap::Row(i) => {
                    self.screen = mk(i as u8);
                    Picked::Row(i as u8)
                }
                ListTap::Page(c) => {
                    self.screen = mk(c as u8);
                    Picked::Moved(Action::Redraw { full: false })
                }
                ListTap::Empty => Picked::Moved(Action::None),
            },
            Event::Select => Picked::Row(cursor),
            Event::Back | Event::Menu | Event::Swipe { .. } => Picked::Back,
            _ => Picked::Moved(Action::None),
        }
    }

    /// The parts a list shows: the set's in learning order, or juz `juz`'s
    /// (0: the whole set).
    fn list_parts(&self, cat: &Catalog, juz: u8) -> Vec<Part> {
        self.state.hifz.order(cat).into_iter().filter(|p| juz == 0 || p.juz == juz).copied().collect()
    }

    /// Stable shortcuts, the day's work first: lesson, next review, library,
    /// lesson editor, map, the near goal, settings.
    fn home_rows(&self, cat: &Catalog) -> Vec<HomeRow> {
        let plan = self.state.hifz.plan(cat, self.today());
        let review = plan.reviews().next().map(HomeRow::Review).unwrap_or(HomeRow::Done);
        alloc::vec![
            HomeRow::Lesson,
            review,
            HomeRow::Surahs,
            HomeRow::SetLesson,
            HomeRow::Map,
            HomeRow::Target,
            HomeRow::Goal,
            HomeRow::Setup,
        ]
    }

    /// Where Memorize opens from the menu: the setup guide the first time
    /// (nothing recorded yet, the guide not yet seen), else its own screen.
    pub(super) fn hifz_entry(&self) -> Screen {
        let h = &self.state.hifz;
        if !h.setup && h.entries.is_empty() && h.lesson.is_none() {
            Screen::HifzSetup { step: SETUP_SET, cursor: h.set_index().unwrap_or(0) as u8 }
        } else {
            Screen::Hifz { cursor: 0 }
        }
    }

    /// The step after `step` (the deadline is skipped without the clock).
    fn setup_next(&self, step: u8) -> u8 {
        match step + 1 {
            SETUP_FINISH if self.today().is_none() => SETUP_BUDGET,
            s => s.min(SETUP_DONE),
        }
    }

    /// The guide's screen for `step`, the cursor on the answer in effect.
    fn setup_at(&self, cat: &Catalog, step: u8) -> Screen {
        let h = &self.state.hifz;
        let nearest = |v: i32, of: &[i32]| (0..of.len()).min_by_key(|&i| (of[i] - v).abs()).unwrap_or(0) as u8;
        let cursor = match step {
            SETUP_SET => h.set_index().unwrap_or(0) as u8,
            // "No" unless something is memorized already.
            SETUP_KNOWN => u8::from(h.tally(cat).parts == 0),
            SETUP_FINISH => match (h.goal, self.today()) {
                (Some((_, end)), Some(t)) => nearest(libm::roundf((end - t) as f32 / 30.44) as i32, &SETUP_MONTHS),
                _ => 0,
            },
            SETUP_BUDGET => nearest(h.budget as i32, &SETUP_BUDGETS.map(|b| b as i32)),
            SETUP_WEEK => nearest(h.week_target as i32, &SETUP_DAYS.map(|d| d as i32)),
            SETUP_CHECK => u8::from(h.listener),
            _ => 0,
        };
        Screen::HifzSetup { step, cursor }
    }

    /// The answers of the guide's `step`, a row each.
    fn setup_rows(&self, cat: &Catalog, step: u8) -> Vec<String> {
        let h = &self.state.hifz;
        match step {
            SETUP_SET => SETS.iter().map(|s| String::from(s.3)).collect(),
            SETUP_KNOWN => alloc::vec![String::from("Yes: tick what I know"), String::from("No: starting fresh")],
            SETUP_FINISH => {
                // Each deadline with the pace it asks for.
                let t = h.tally(cat);
                let total: f32 = h.order(cat).iter().map(|p| p.size).sum();
                let left = (total - t.pages).max(0.0);
                SETUP_MONTHS
                    .iter()
                    .map(|&m| match m {
                        0 => String::from("No deadline"),
                        m => {
                            let per_week = left * 7.0 / (m as f32 * 30.44);
                            format!("{}: {} a week", months_text(m), pages_text((libm::ceilf(per_week * 4.0) as u16).max(1)))
                        }
                    })
                    .collect()
            }
            SETUP_BUDGET => SETUP_BUDGETS.iter().map(|&b| capitalized(&pages_text(b))).collect(),
            SETUP_WEEK => SETUP_DAYS.iter().map(|d| if *d == 7 { String::from("Every day") } else { format!("{d} days a week") }).collect(),
            SETUP_CHECK => alloc::vec![String::from("Me, on my own"), String::from("A listener (parent, teacher)")],
            _ => alloc::vec![String::from(if h.lesson.is_some() { "Go to the lesson" } else { "Choose the first lesson" }), String::from("Name & rewards"), String::from("Choose a first goal"), String::from("Go to Memorize")],
        }
    }

    /// Answer `r` of the guide's `step`: set it and go on to the next.
    fn setup_pick(&mut self, cat: &Catalog, step: u8, r: u8) -> Action {
        let today = self.today();
        let i = r as usize;
        let h = &mut self.state.hifz;
        match step {
            SETUP_SET => {
                let (a, b, down, _) = SETS[i.min(SETS.len() - 1)];
                h.first = a;
                h.last = b;
                h.downward = down;
            }
            SETUP_KNOWN => {
                if r == 0 {
                    self.screen = Screen::HifzKnown { cursor: 0, picked: 0, setup: true };
                    return Action::Redraw { full: false };
                }
            }
            SETUP_FINISH => {
                let m = SETUP_MONTHS[i.min(SETUP_MONTHS.len() - 1)];
                h.goal = match today {
                    Some(t) if m > 0 => Some((t, t + (m as f32 * 30.44) as i32)),
                    _ => None,
                };
            }
            SETUP_BUDGET => h.budget = SETUP_BUDGETS[i.min(SETUP_BUDGETS.len() - 1)],
            SETUP_WEEK => h.week_target = SETUP_DAYS[i.min(SETUP_DAYS.len() - 1)],
            SETUP_CHECK => h.listener = r == 1,
            _ => {
                // The guide is through.
                h.setup = true;
                self.screen = match r {
                    0 => match self.state.hifz.lesson {
                        Some(_) => Screen::Hifz { cursor: 0 },
                        None => {
                            let (surah, from, to) = self.next_lesson(cat);
                            Screen::HifzLesson { surah, from, to, cursor: 3 }
                        }
                    },
                    1 => Screen::HifzRewards { cursor: 0 },
                    2 => self.target_screen(),
                    _ => Screen::Hifz { cursor: 0 },
                };
                return Action::Save;
            }
        }
        self.screen = self.setup_at(cat, self.setup_next(step));
        Action::Save
    }

    /// Back in the guide: the step before, or (from the first) Memorize,
    /// the guide then counted as seen.
    fn setup_back(&mut self, cat: &Catalog, step: u8) -> Action {
        if step == SETUP_SET {
            self.state.hifz.setup = true;
            self.back_home(cat, HomeRow::Setup);
            return Action::Save;
        }
        let before = match step - 1 {
            SETUP_FINISH if self.today().is_none() => SETUP_KNOWN,
            s => s,
        };
        self.screen = self.setup_at(cat, before);
        Action::Redraw { full: false }
    }

    /// The Memorize row of the next review (or of "nothing scheduled").
    fn review_cursor(&self, cat: &Catalog) -> u8 {
        self.home_rows(cat).iter().position(|r| matches!(r, HomeRow::Review(_) | HomeRow::Done)).unwrap_or(0) as u8
    }

    /// A review was recorded: end the session and go on to the next one's
    /// row on Memorize, or, when it was the day's last (`due_before`
    /// reviews were left, none are now), to "Done for today".
    fn after_review(&mut self, cat: &Catalog, due_before: usize) -> Action {
        let left = self.state.hifz.plan(cat, self.today()).reviews().count();
        let next = if due_before > 0 && left == 0 { Screen::HifzDone } else { Screen::Hifz { cursor: self.review_cursor(cat) } };
        self.end_session(next)
    }

    /// The lesson to offer next: the next part's ayat from where it was
    /// left, three at a time.
    fn next_lesson(&self, cat: &Catalog) -> (u8, u16, u16) {
        let h = &self.state.hifz;
        match h.next_new(cat) {
            Some(p) => {
                let from = (h.entry_of(p).learned + 1).clamp(p.from, p.to);
                (p.surah, from, (from + 2).min(p.to))
            }
            None => (h.last, 1, ayah_count(h.last).min(3)),
        }
    }

    /// Open Memorize row `row`: a review starts at once (hidden, or the full
    /// text for a listener when reviews are checked by one); the lesson
    /// opens its part; the rest open their screens.
    fn home_activate(&mut self, idx: &PackIndex<'_>, cat: &Catalog, row: HomeRow) -> Action {
        match row {
            HomeRow::Lesson => match self.state.hifz.lesson.and_then(|l| cat.containing(l.surah, l.from)) {
                Some(p) => {
                    self.screen = Screen::HifzItem { surah: p.surah, from: p.from, cursor: 0 };
                    Action::Redraw { full: false }
                }
                None => self.home_activate(idx, cat, HomeRow::SetLesson),
            },
            HomeRow::Review(k) => match cat.find(k) {
                Some(p) => {
                    let kind = if self.state.hifz.listener { SessionKind::Listen } else { SessionKind::Hidden };
                    self.start_session(idx, p.surah, kind, p.from, p.to)
                }
                None => Action::None,
            },
            HomeRow::Done => self.home_activate(idx, cat, HomeRow::Surahs),
            HomeRow::Map => {
                self.screen = Screen::HifzMap;
                Action::Redraw { full: true }
            }
            HomeRow::Surahs => {
                let h = &self.state.hifz;
                let at = h.next_new(cat).and_then(|n| h.order(cat).iter().position(|p| p.key() == n.key())).unwrap_or(0);
                self.screen = Screen::HifzSurahs { cursor: at as u16, juz: 0 };
                Action::Redraw { full: false }
            }
            HomeRow::SetLesson => {
                let (surah, from, to) = match self.state.hifz.lesson {
                    Some(l) => (l.surah, l.from, l.to),
                    None => self.next_lesson(cat),
                };
                self.screen = Screen::HifzLesson { surah, from, to, cursor: 0 };
                Action::Redraw { full: false }
            }
            HomeRow::Target => {
                self.screen = self.target_screen();
                Action::Redraw { full: false }
            }
            HomeRow::Goal => {
                self.screen = Screen::HifzGoal { cursor: 0 };
                Action::Redraw { full: false }
            }
            HomeRow::Setup => {
                self.screen = self.setup_at(cat, SETUP_SET);
                Action::Redraw { full: false }
            }
        }
    }

    /// What can be done with part `p`, by its stage: the lesson's rows when
    /// the lesson is in it, practice once it is learned, "Start learning it"
    /// or "I know it already" before.
    fn item_rows(&self, p: &Part) -> Vec<(ItemRow, &'static str)> {
        let h = &self.state.hifz;
        let stage = h.entry_of(p).stage;
        let lesson_here = h.lesson.is_some_and(|l| l.surah == p.surah && l.to >= p.from && l.from <= p.to);
        let mut rows = Vec::new();
        if lesson_here {
            rows.push((ItemRow::ReadLesson, "Read the lesson"));
            rows.push((ItemRow::TestLesson, "Test yourself"));
            rows.push((ItemRow::KnowLesson, "I know the lesson"));
        }
        if stage.reviewed() {
            rows.push((ItemRow::Recite, "Recite from memory"));
            rows.push((ItemRow::FirstWords, "Recite with hints"));
        }
        rows.push((ItemRow::Read, "Read it"));
        if stage.reviewed() {
            rows.push((ItemRow::Prayed, "I prayed with it today"));
        }
        rows.push((ItemRow::Listen, "Review with a listener"));
        if !stage.reviewed() && !lesson_here {
            rows.push((ItemRow::StartLearning, "Start learning it"));
            rows.push((ItemRow::KnowIt, "I know it already"));
        }
        if stage != Stage::New {
            rows.push((ItemRow::Reset, "Start over"));
        }
        rows
    }

    /// Do row `row` of part `p`'s screen: start a session, record a prayer or
    /// a lesson learned, set a lesson, or ask before starting it over.
    fn item_activate(&mut self, idx: &PackIndex<'_>, cat: &Catalog, p: &Part, row: ItemRow) -> Action {
        let today = self.today();
        let lesson = self.state.hifz.lesson.filter(|l| l.surah == p.surah);
        match row {
            ItemRow::ReadLesson => match lesson {
                Some(l) => self.start_session(idx, p.surah, SessionKind::Read, l.from, l.to),
                None => Action::None,
            },
            ItemRow::TestLesson => match lesson {
                Some(l) => self.start_session(idx, p.surah, SessionKind::Hidden, l.from, l.to),
                None => Action::None,
            },
            ItemRow::KnowLesson => {
                self.state.hifz.lesson_learned(cat, today);
                self.screen = Screen::Hifz { cursor: 0 };
                Action::Save
            }
            ItemRow::Recite => self.start_session(idx, p.surah, SessionKind::Hidden, p.from, p.to),
            ItemRow::FirstWords => self.start_session(idx, p.surah, SessionKind::FirstWords, p.from, p.to),
            ItemRow::Read => self.start_session(idx, p.surah, SessionKind::Read, p.from, p.to),
            ItemRow::Prayed => {
                self.state.hifz.prayed(p.key(), today);
                let line = if today.is_some() { "It counts as reviewed today and stays fresh. It moves up only when it is recited and checked." } else { "Noted. Set the clock (join Wi-Fi) for it to count as reviewed today." };
                self.screen = Screen::Notice {
                    title: format!("{}: prayed with", Self::part_name(idx, p)),
                    lines: alloc::vec![String::from(line)],
                    back: alloc::boxed::Box::new(Screen::Hifz { cursor: self.review_cursor(cat) }),
                };
                Action::Save
            }
            ItemRow::Listen => self.start_session(idx, p.surah, SessionKind::Listen, p.from, p.to),
            ItemRow::StartLearning => {
                let from = (self.state.hifz.entry_of(p).learned + 1).clamp(p.from, p.to);
                self.screen = Screen::HifzLesson { surah: p.surah, from, to: (from + 2).min(p.to), cursor: 0 };
                Action::Redraw { full: false }
            }
            ItemRow::KnowIt => {
                self.state.hifz.mark_ready(p, today);
                self.screen = Screen::HifzItem { surah: p.surah, from: p.from, cursor: 0 };
                Action::Save
            }
            ItemRow::Reset => {
                self.screen = Screen::Confirm {
                    title: format!("Start {} over?", Self::part_name(idx, p)),
                    lines: alloc::vec![String::from("Its record goes: memorized or not, reviews, and the words to watch.")],
                    action: Confirm::HifzReset(p.surah, p.from),
                    back: alloc::boxed::Box::new(Screen::HifzItem { surah: p.surah, from: p.from, cursor: 0 }),
                };
                Action::Redraw { full: false }
            }
        }
    }

    /// The confirmed "Start over".
    pub(super) fn confirm_hifz_reset(&mut self, surah: u8, from: u16) -> Action {
        self.state.hifz.reset(PartKey { surah, from });
        self.screen = Screen::HifzItem { surah, from, cursor: 0 };
        Action::Save
    }

    /// Tap or select a field to browse choices; physical Next/Prev still
    /// allow fine adjustment. The final rows save or clear the lesson.
    #[allow(clippy::too_many_arguments)]
    fn handle_lesson(&mut self, ev: Event, cat: &Catalog, surah: u8, from: u16, to: u16, cursor: u8) -> Action {
        const N: u8 = 5;
        let mk = |surah, from, to, cursor| Screen::HifzLesson { surah, from, to, cursor };
        // Steps: rows 0-2 change a value (Next/Prev, or a tap on the row's
        // left half for less, right half for more).
        let step = |app: &mut App, row: u8, more: bool| -> Action {
            let order: Vec<u8> = app.state.hifz.surahs().collect();
            let (mut s, mut f, mut t) = (surah, from, to);
            match row {
                0 => {
                    let i = order.iter().position(|&x| x == s).unwrap_or(0);
                    let len = order.len();
                    s = order[if more { (i + 1) % len } else { (i + len - 1) % len }];
                    // Where the surah was left: its first part not learned.
                    let h = &app.state.hifz;
                    let p = cat.of_surah(s).find(|p| !h.entry_of(p).stage.reviewed()).or_else(|| cat.of_surah(s).next());
                    f = p.map_or(1, |p| (h.entry_of(p).learned + 1).clamp(p.from, p.to));
                    t = p.map_or(ayah_count(s), |p| (f + 2).min(p.to));
                }
                1 => {
                    f = if more { (f + 1).min(ayah_count(s)) } else { f.saturating_sub(1).max(1) };
                    t = t.max(f);
                }
                2 => {
                    t = if more { (t + 1).min(ayah_count(s)) } else { t.saturating_sub(1).max(f) };
                }
                _ => return Action::None,
            }
            app.screen = mk(s, f, t, row);
            Action::Redraw { full: false }
        };
        match ev {
            Event::Up => {
                self.screen = mk(surah, from, to, (cursor + N - 1) % N);
                Action::Redraw { full: false }
            }
            Event::Down => {
                self.screen = mk(surah, from, to, (cursor + 1) % N);
                Action::Redraw { full: false }
            }
            Event::Next | Event::Prev if cursor < 3 => step(self, cursor, ev == Event::Next),
            Event::Next | Event::Prev => {
                self.screen = mk(surah, from, to, if ev == Event::Next { (cursor + 1) % N } else { (cursor + N - 1) % N });
                Action::Redraw { full: false }
            }
            Event::Tap { x, y } => match self.list_tap(cursor as u16, N as u16, x, y) {
                ListTap::Title => self.back_home(cat, HomeRow::SetLesson),
                ListTap::Row(r) if r < 3 => self.open_lesson_picker(surah, from, to, r as u8),
                ListTap::Row(3) => self.lesson_pick(cat, true, surah, from, to),
                ListTap::Row(_) => self.lesson_pick(cat, false, surah, from, to),
                ListTap::Page(c) => {
                    self.screen = mk(surah, from, to, c as u8);
                    Action::Redraw { full: false }
                }
                ListTap::Empty => Action::None,
            },
            Event::Select => match cursor {
                3 => self.lesson_pick(cat, true, surah, from, to),
                4 => self.lesson_pick(cat, false, surah, from, to),
                r => self.open_lesson_picker(surah, from, to, r),
            },
            Event::Back | Event::Menu | Event::Swipe { .. } => self.back_home(cat, HomeRow::SetLesson),
            _ => Action::None,
        }
    }

    fn open_lesson_picker(&mut self, surah: u8, from: u16, to: u16, field: u8) -> Action {
        let cursor = match field {
            0 => self.state.hifz.surahs().position(|s| s == surah).unwrap_or(0) as u16,
            1 => from - 1,
            _ => to - from,
        };
        self.screen = Screen::HifzLessonPick { surah, from, to, field, cursor };
        Action::Redraw { full: false }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_lesson_picker(&mut self, ev: Event, cat: &Catalog, surah: u8, from: u16, to: u16, field: u8, cursor: u16) -> Action {
        if matches!(ev, Event::Back | Event::Menu) || matches!(ev, Event::Tap { y, .. } if self.row_at(y) == u16::MAX) {
            self.screen = Screen::HifzLesson { surah, from, to, cursor: field };
            return Action::Redraw { full: false };
        }
        // Numeric input on a picker must not open the reader's Go to page.
        if matches!(ev, Event::Digit(_)) {
            return Action::None;
        }
        let order: Vec<u8> = self.state.hifz.surahs().collect();
        let len = match field { 0 => order.len() as u16, 1 => ayah_count(surah), _ => ayah_count(surah) - from + 1 };
        self.handle_list(ev, cursor, len, |app, i| {
            let (s, f, t) = match field {
                0 if order[i as usize] == surah => (surah, from, to),
                0 => {
                    let s = order[i as usize];
                    let h = &app.state.hifz;
                    let p = cat.of_surah(s).find(|p| !h.entry_of(p).stage.reviewed()).or_else(|| cat.of_surah(s).next());
                    let f = p.map_or(1, |p| (h.entry_of(p).learned + 1).clamp(p.from, p.to));
                    (s, f, p.map_or(ayah_count(s), |p| (f + 2).min(p.to)))
                }
                1 => (surah, i + 1, to.max(i + 1)),
                _ => (surah, from, from + i),
            };
            app.screen = Screen::HifzLesson { surah: s, from: f, to: t, cursor: field };
            Action::Redraw { full: false }
        }, |cursor| Screen::HifzLessonPick { surah, from, to, field, cursor })
    }

    /// Set the lesson (`set`) or clear it, then back to Memorize.
    fn lesson_pick(&mut self, cat: &Catalog, set: bool, surah: u8, from: u16, to: u16) -> Action {
        if set {
            let today = self.today();
            self.state.hifz.set_lesson(cat, surah, from, to, today);
        } else {
            self.state.hifz.lesson = None;
        }
        self.screen = Screen::Hifz { cursor: 0 };
        Action::Save
    }

    /// Move goal row `r` in either direction (or open the screen it leads
    /// to).
    fn goal_step(&mut self, cat: &Catalog, r: u8, more: bool) -> Action {
        let today = self.today();
        let step = |i: usize, n: usize| if more { (i + 1) % n } else { (i + n - 1) % n };
        let h = &mut self.state.hifz;
        match r {
            GOAL_SET => {
                let i = h.set_index().map_or(0, |i| step(i, SETS.len()));
                let (a, b, down, _) = SETS[i];
                h.first = a;
                h.last = b;
                h.downward = down;
            }
            GOAL_FINISH => {
                let Some(t) = today else {
                    self.screen = Screen::Notice {
                        title: String::from("Set the clock first"),
                        lines: alloc::vec![String::from("A goal needs the date: join Wi-Fi in Wi-Fi & updates and the clock sets itself.")],
                        back: alloc::boxed::Box::new(Screen::HifzGoal { cursor: GOAL_FINISH }),
                    };
                    return Action::Redraw { full: false };
                };
                // The months still to go, to the nearest offered; the day the
                // goal began stays, so the pace so far is still measured.
                let months = h.goal.map_or(0, |(_, b)| libm::roundf((b - t) as f32 / 30.44) as i32);
                let i = (0..GOAL_MONTHS.len()).min_by_key(|&i| (GOAL_MONTHS[i] - months).abs()).unwrap_or(0);
                let next = GOAL_MONTHS[step(i, GOAL_MONTHS.len())];
                let start = h.goal.map_or(t, |(a, _)| a.min(t));
                h.goal = (next > 0).then(|| (start, t + (next as f32 * 30.44) as i32));
            }
            GOAL_BUDGET => {
                let i = BUDGETS.iter().position(|&b| b >= h.budget).unwrap_or(0);
                h.budget = BUDGETS[step(i, BUDGETS.len())];
            }
            GOAL_WEEK => h.week_target = step(h.week_target.saturating_sub(1) as usize, 7) as u8 + 1,
            GOAL_CHECK => h.listener = !h.listener,
            GOAL_KNOWN => {
                let _ = cat;
                self.screen = Screen::HifzKnown { cursor: 0, picked: 0, setup: false };
                return Action::Redraw { full: false };
            }
            GOAL_REWARDS => {
                self.screen = Screen::HifzRewards { cursor: 0 };
                return Action::Redraw { full: false };
            }
            GOAL_SLEEP => {
                let original = self.state.settings.sleep_screen;
                let mut previous = original;
                // One cycle at most: a clock saved on a reader without one
                // is not in it, and the search would never end.
                let mut found = more;
                for _ in 0..4 {
                    let next = self.next_sleep_screen();
                    if more || next == original {
                        self.state.settings.sleep_screen = if more { next } else { previous };
                        found = true;
                        break;
                    }
                    self.state.settings.sleep_screen = next;
                    previous = next;
                }
                if !found {
                    // Back from where that clock would have stood.
                    self.state.settings.sleep_screen = crate::app::SleepScreen::Hadith;
                }
            }
            _ => return Action::None,
        }
        self.screen = Screen::HifzGoal { cursor: r };
        Action::Save
    }

    // ------------------------------------------------------------ the near goal

    /// What Next goal opens: its first question, or (a goal needs the
    /// date) a notice while the clock is not set.
    fn target_screen(&self) -> Screen {
        if self.today().is_none() {
            return Screen::Notice {
                title: String::from("Set the clock first"),
                lines: alloc::vec![String::from("A goal needs the date: join Wi-Fi in Wi-Fi & updates and the clock sets itself.")],
                back: alloc::boxed::Box::new(Screen::Hifz { cursor: 0 }),
            };
        }
        Screen::HifzTarget { step: 0, cursor: 0, pick: 0 }
    }

    /// `to` is the last part of its juz in the learning order.
    fn ends_juz(&self, cat: &Catalog, to: &Part) -> bool {
        let order = self.state.hifz.order(cat);
        let next = order.iter().position(|p| p.key() == to.key()).and_then(|i| order.get(i + 1));
        !next.is_some_and(|n| n.juz == to.juz)
    }

    /// What reaching `to` is called: its juz when it ends one (and the
    /// stretch is `many` parts), its surah when it ends that, else its page.
    fn reach_name(&self, idx: &PackIndex<'_>, cat: &Catalog, to: &Part, many: bool) -> String {
        if many && self.ends_juz(cat, to) {
            format!("Juz {}", to.juz)
        } else if to.to == ayah_count(to.surah) {
            Self::surah_name(idx, to.surah)
        } else if to.page > 0 {
            format!("page {}", to.page)
        } else {
            Self::part_name(idx, to)
        }
    }

    /// The near goal in the screens' words. None when there is none, or it
    /// is not in the set being memorized.
    fn target_view(&self, idx: &PackIndex<'_>, cat: &Catalog) -> Option<TargetView> {
        let h = &self.state.hifz;
        let t = h.target?;
        let parts = h.target_parts(cat)?;
        Some(TargetView {
            name: self.reach_name(idx, cat, parts.last()?, parts.len() > 1),
            unit: Unit::of(&parts),
            end: t.end,
            status: self.today().and_then(|d| h.target_status(cat, d)),
        })
    }

    /// The stamp of the part at (`surah`, `from`) reached the near goal.
    fn target_reached_by(&self, cat: &Catalog, surah: u8, from: u16) -> bool {
        let h = &self.state.hifz;
        self.today().and_then(|t| h.target_status(cat, t)).is_some_and(|s| s.reached()) && h.target_parts(cat).is_some_and(|ps| ps.iter().any(|p| p.surah == surah && p.from == from))
    }

    /// The Memorize row's second line on the near goal.
    fn target_value(&self, idx: &PackIndex<'_>, cat: &Catalog) -> String {
        let Some(v) = self.target_view(idx, cat) else {
            return String::from(if self.state.hifz.target.is_some() { "Not in this set. Tap to choose another" } else { "A few surahs or pages, by a day you choose" });
        };
        let name = capitalized(&v.name);
        match (v.status, self.today()) {
            (Some(s), _) if s.reached() => format!("{name} reached! Tap to choose the next"),
            (Some(s), _) if s.pace.days_left < 0 => format!("{name}: {}. Tap for a new day", v.count(&s)),
            (Some(s), Some(t)) => format!("{name} by {}: {}", short_date(v.end, t), v.count(&s)),
            _ => format!("{name}: set the clock to follow it"),
        }
    }

    /// A note on the near goal's pace while it is running: what is left,
    /// the days, the pace that takes, and whether the learner is on it.
    fn target_note(&self, idx: &PackIndex<'_>, cat: &Catalog) -> Option<String> {
        let v = self.target_view(idx, cat)?;
        let s = v.status.filter(|s| !s.reached() && s.pace.days_left >= 0)?;
        let (parts, pages) = (s.of - s.parts, s.pace.total - s.pace.done);
        let when = match s.pace.days_left {
            0 => String::from("by today"),
            1 => String::from("by tomorrow"),
            n => format!("in {n} days"),
        };
        let rate = rate_text(v.unit, parts, pages, s.pace.days_left).map(|r| format!(", {r}")).unwrap_or_default();
        // A tenth of the stretch either way is on pace.
        let slack = s.pace.total * 0.1;
        let pace = match s.pace.ahead() {
            a if a > slack => "Ahead of pace",
            a if a < -slack => "A little behind",
            _ => "On pace",
        };
        Some(format!("Goal: {} to go {when}{rate}. {pace}.", amount(v.unit, parts, pages)))
    }

    /// The rows of Next goal, each a label and a line under it. Step 0:
    /// the stretches on offer and "No goal for now"; step 1: the days on
    /// offer for stretch `pick`, each with the pace it asks for.
    fn target_rows(&self, idx: &PackIndex<'_>, cat: &Catalog, step: u8, pick: u8) -> Vec<(String, String)> {
        let h = &self.state.hifz;
        let stretches = h.stretches(cat);
        if step == 0 {
            let mut rows: Vec<(String, String)> = stretches.iter().filter_map(|s| self.stretch_row(idx, cat, s)).collect();
            rows.push((String::from("No goal for now"), String::from(if h.target.is_some() { "Take the goal off" } else { "Learn at your own pace" })));
            return rows;
        }
        let (Some(s), Some(today)) = (stretches.get(pick as usize), self.today()) else { return Vec::new() };
        let unit = h.span(cat, s.from, s.to).map_or(Unit::Mixed, |ps| Unit::of(&ps));
        target_days(s.pages)
            .into_iter()
            .map(|(days, label)| {
                let rate = rate_text(unit, s.parts, s.pages, days).map(|r| format!(": {r}")).unwrap_or_default();
                (String::from(label), format!("by {}{rate}", short_date(today + days, today)))
            })
            .collect()
    }

    /// A stretch as a row of Next goal: "3 surahs / up to Al-Ikhlas",
    /// "Finish Juz 30 / 35 surahs, up to An-Naba", "5 pages / up to page 7".
    fn stretch_row(&self, idx: &PackIndex<'_>, cat: &Catalog, s: &Stretch) -> Option<(String, String)> {
        let parts = self.state.hifz.span(cat, s.from, s.to)?;
        let to = *parts.last()?;
        let unit = Unit::of(&parts);
        let many = s.parts > 1;
        let size = amount(unit, s.parts, s.pages);
        let ends_surah = to.to == ayah_count(to.surah);
        let end = if ends_surah { Self::surah_name(idx, to.surah) } else { format!("page {}", to.page) };
        Some(if many && self.ends_juz(cat, to) {
            (format!("Finish Juz {}", to.juz), format!("{size}, up to {end}"))
        } else if many && ends_surah && !to.whole() {
            (format!("Finish {}", Self::surah_name(idx, to.surah)), format!("{size}, up to page {}", to.page))
        } else if to.whole() && !many {
            (String::from("Next surah"), format!("{}, {}", Self::surah_name(idx, to.surah), ayat(to.ayat())))
        } else if !many {
            (String::from("Next page"), format!("{}, page {}", Self::part_name(idx, to), to.page))
        } else {
            (capitalized(&size), format!("up to {end}"))
        })
    }

    /// Row `r` of Next goal picked. Step 0: a stretch leads to "by when"
    /// (the cursor on a gentle pace), the last row takes the goal off;
    /// step 1 sets the goal from today.
    fn target_pick(&mut self, cat: &Catalog, step: u8, pick: u8, r: u8) -> Action {
        let stretches = self.state.hifz.stretches(cat);
        if step == 0 {
            let Some(s) = stretches.get(r as usize) else {
                self.state.hifz.target = None;
                self.back_home(cat, HomeRow::Target);
                return Action::Save;
            };
            let gentle = (s.pages * TARGET_DAYS_A_PAGE) as i32;
            let days = target_days(s.pages);
            let cursor = (0..days.len()).min_by_key(|&i| (days[i].0 - gentle).abs()).unwrap_or(0) as u8;
            self.screen = Screen::HifzTarget { step: 1, cursor, pick: r };
            return Action::Redraw { full: false };
        }
        let (Some(s), Some(today)) = (stretches.get(pick as usize), self.today()) else { return self.back_home(cat, HomeRow::Target) };
        let offered = target_days(s.pages);
        let Some(&(days, _)) = offered.get((r as usize).min(offered.len().saturating_sub(1))) else { return self.back_home(cat, HomeRow::Target) };
        self.state.hifz.set_target(s, today, days);
        self.back_home(cat, HomeRow::Target);
        Action::Save
    }

    /// The rows of Name & rewards: the name, each reward, and "Add a
    /// reward" while there is room for one.
    fn reward_rows(&self) -> u8 {
        let n = self.state.hifz.rewards.len();
        (1 + n + usize::from(n < REWARDS_KEPT)) as u8
    }

    /// Events on Name & rewards: the name and "Add a reward" open the
    /// keyboard; a reward's row steps the count it is earned at (a tap's
    /// side says which way), and below 1 takes it off.
    fn handle_rewards(&mut self, ev: Event, cat: &Catalog, cursor: u8) -> Action {
        let n = self.state.hifz.rewards.len() as u8;
        let rows = self.reward_rows();
        let cursor = cursor.min(rows - 1);
        let on_reward = (1..=n).contains(&cursor);
        if on_reward && matches!(ev, Event::Next | Event::Prev) {
            return self.reward_step(cursor, ev == Event::Next);
        }
        match self.rows_event(ev, cursor, rows, |c| Screen::HifzRewards { cursor: c }) {
            Picked::Row(0) => {
                self.screen = Screen::Keyboard(Keyboard::new(KeyboardPurpose::LearnerName, self.state.hifz.name.clone()));
                Action::Redraw { full: false }
            }
            Picked::Row(r) if r <= n => self.reward_step(r, !matches!(ev, Event::Tap { x, .. } if x < self.ui_cfg().width as u16 / 2)),
            Picked::Row(_) => {
                // The next one a few past the last (or past what is memorized),
                // but within the set: none when every part of it is memorized.
                let h = &self.state.hifz;
                let t = h.tally(cat);
                let (have, total) = (t.parts, t.of.min(999));
                let base = h.rewards.iter().map(|r| r.at).max().unwrap_or(0).max(have);
                let at = (base + 5).min(total);
                if at <= have {
                    return Action::None;
                }
                self.screen = Screen::Keyboard(Keyboard::new(KeyboardPurpose::Reward { at }, String::new()));
                Action::Redraw { full: false }
            }
            Picked::Back => {
                self.screen = Screen::HifzGoal { cursor: GOAL_REWARDS };
                Action::Redraw { full: false }
            }
            Picked::Moved(a) => a,
        }
    }

    /// Move the reward on row `row` one part later or sooner; below 1 it
    /// is taken off.
    fn reward_step(&mut self, row: u8, more: bool) -> Action {
        let i = row as usize - 1;
        let rewards = &mut self.state.hifz.rewards;
        let Some(r) = rewards.get_mut(i) else { return Action::None };
        if more {
            r.at = (r.at + 1).min(999);
        } else if r.at > 1 {
            r.at -= 1;
        } else {
            rewards.remove(i);
        }
        self.screen = Screen::HifzRewards { cursor: row.min(self.reward_rows() - 1) };
        Action::Save
    }

    /// The keyboard's Save on the learner's name.
    pub(super) fn hifz_name_typed(&mut self, text: &str) -> Action {
        self.state.hifz.name = String::from(text.trim());
        self.screen = Screen::HifzRewards { cursor: 0 };
        Action::Save
    }

    /// The keyboard's Save on a new reward's words, earned at `at`.
    pub(super) fn hifz_reward_typed(&mut self, at: u16, text: &str) -> Action {
        let rewards = &mut self.state.hifz.rewards;
        if !text.trim().is_empty() && rewards.len() < REWARDS_KEPT {
            rewards.push(Reward { at: at.max(1), text: String::from(text.trim()) });
        }
        self.screen = Screen::HifzRewards { cursor: self.state.hifz.rewards.len() as u8 };
        Action::Save
    }

    /// The rows "Already memorized" offers: the set's surahs in learning
    /// order when they are all whole, else the 30 juz.
    fn known_rows(&self, cat: &Catalog) -> Vec<Known> {
        let h = &self.state.hifz;
        // A row a bit of `picked` (u64): more surahs than that go by juz.
        if h.by_surah(cat) && h.surahs().count() <= 64 {
            h.surahs().map(Known::Surah).collect()
        } else {
            (1..=30).map(Known::Juz).collect()
        }
    }

    /// The whole of row `k` is memorized already (its box stays ticked).
    fn known_full(&self, cat: &Catalog, k: Known) -> bool {
        let mut parts = cat.parts.iter().filter(|p| match k {
            Known::Surah(s) => p.surah == s,
            Known::Juz(j) => p.juz == j,
        });
        parts.all(|p| self.state.hifz.memorized(p))
    }

    /// Events on "Already memorized": the rows to tick, then a row that
    /// adds them.
    fn handle_known(&mut self, ev: Event, cat: &Catalog, cursor: u16, picked: u64, setup: bool) -> Action {
        let rows = self.known_rows(cat);
        let n = rows.len() as u16;
        let a = self.handle_list(
            ev,
            cursor,
            n + 1,
            |app, i| {
                if i < n {
                    // What is memorized already stays ticked.
                    let picked = if app.known_full(cat, rows[i as usize]) { picked } else { picked ^ (1 << i) };
                    app.screen = Screen::HifzKnown { cursor: i, picked, setup };
                    return Action::Redraw { full: false };
                }
                if picked == 0 {
                    return Action::None;
                }
                let ticked: Vec<Known> = rows.iter().enumerate().filter(|(i, _)| picked & (1 << i) != 0).map(|(_, k)| *k).collect();
                let parts: Vec<&Part> = cat
                    .parts
                    .iter()
                    .filter(|p| ticked.iter().any(|k| match *k {
                        Known::Surah(s) => p.surah == s,
                        Known::Juz(j) => p.juz == j,
                    }))
                    .collect();
                let today = app.today();
                app.state.hifz.add_known(&parts, today);
                app.screen = if setup { app.setup_at(cat, app.setup_next(SETUP_KNOWN)) } else { Screen::HifzGoal { cursor: GOAL_KNOWN } };
                Action::Save
            },
            |c| Screen::HifzKnown { cursor: c, picked, setup },
        );
        if self.screen == Screen::Reading && a == (Action::Redraw { full: true }) {
            // Back goes to Goal & pace (or the setup guide), not the page.
            self.screen = if setup { self.setup_at(cat, SETUP_KNOWN) } else { Screen::HifzGoal { cursor: GOAL_KNOWN } };
            return Action::Redraw { full: false };
        }
        a
    }

    /// Grade row `r` of the grade screen (3: don't count it).
    fn grade(&mut self, cat: &Catalog, r: u8) -> Action {
        let Some(s) = self.session.clone() else {
            self.screen = Screen::Hifz { cursor: 0 };
            return Action::Redraw { full: true };
        };
        let today = self.today();
        let grade = match r {
            0 => Some(Grade::Good),
            1 => Some(Grade::Shaky),
            2 => Some(Grade::Forgot),
            _ => None,
        };
        let part = cat.containing(s.surah, s.from).copied().filter(|p| s.is_part(p));
        let due_before = self.state.hifz.plan(cat, today).reviews().count();
        let h = &mut self.state.hifz;
        let lesson = h.lesson.filter(|l| l.surah == s.surah && l.from == s.from && l.to == s.to);
        match (grade, lesson, part) {
            (Some(Grade::Good), Some(_), _) => h.lesson_learned(cat, today),
            // A lesson not yet sure stays the lesson; the day counts.
            (Some(_), Some(_), _) => h.worked(today),
            (Some(g), None, Some(p)) => h.review(p.key(), g, today),
            (Some(_), None, None) => h.worked(today),
            (None, _, _) => {}
        }
        if grade.is_some() && lesson.is_none() && part.is_some() {
            return self.after_review(cat, due_before);
        }
        let cursor = if lesson.is_some() { 0 } else { self.review_cursor(cat) };
        self.end_session(Screen::Hifz { cursor })
    }

    /// The stamp screen's rows: stamp it or not yet when the session heard a
    /// whole part not yet memorized, else save the slips; and "don't count it".
    fn stamp_rows(&self, cat: &Catalog) -> Vec<(StampRow, String)> {
        let Some(s) = &self.session else { return alloc::vec![(StampRow::Discard, String::from("Back"))] };
        let part = cat.containing(s.surah, s.from).filter(|p| s.is_part(p));
        let slips = slips(s.marks.len());
        let mut rows = Vec::new();
        match part {
            Some(p) if self.state.hifz.entry_of(p).stage != Stage::Memorized => {
                rows.push((StampRow::Stamp, String::from("Confirm memorized")));
                rows.push((StampRow::NotYet, format!("Not yet ({slips})")));
            }
            _ => rows.push((StampRow::NotYet, format!("Save: {slips}"))),
        }
        rows.push((StampRow::Discard, String::from("Don't count it")));
        rows
    }

    /// Record a listening session as `row` says, end it, and go to the
    /// celebration (a stamp) or back to the part.
    fn stamp(&mut self, cat: &Catalog, row: StampRow) -> Action {
        let Some(s) = self.session.clone() else {
            self.screen = Screen::Hifz { cursor: 0 };
            return Action::Redraw { full: true };
        };
        let today = self.today();
        let part = cat.containing(s.surah, s.from).copied();
        let item = Screen::HifzItem { surah: s.surah, from: s.from, cursor: 0 };
        match (row, part) {
            (StampRow::Stamp, Some(p)) => {
                let due_before = self.state.hifz.plan(cat, today).reviews().count();
                self.state.hifz.listened(&p, &s.marks, true, today);
                let day_done = due_before > 0 && self.state.hifz.plan(cat, today).reviews().count() == 0;
                self.end_session(Screen::HifzCelebrate { surah: p.surah, from: p.from, day_done })
            }
            (StampRow::NotYet, Some(p)) => {
                // Words caught in a lesson's ayat are kept with their part.
                let due_before = self.state.hifz.plan(cat, today).reviews().count();
                let review = s.is_part(&p) && self.state.hifz.entry_of(&p).stage.reviewed();
                self.state.hifz.listened(&p, &s.marks, false, today);
                if review {
                    // A part in the rotation heard: that was its review.
                    return self.after_review(cat, due_before);
                }
                self.end_session(item)
            }
            _ => self.end_session(item),
        }
    }

    // ------------------------------------------------------------ screens: drawing

    /// Draw the Memorize screens; false for any other screen.
    pub(super) fn render_hifz(&self, idx: &PackIndex<'_>, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) -> bool {
        if !is_hifz(&self.screen) {
            return false;
        }
        let cat = Catalog::from_pack(idx);
        match &self.screen {
            Screen::Hifz { cursor } => self.render_home(idx, &cat, *cursor, fonts, canvas, cache),
            Screen::HifzMap => self.render_map(idx, &cat, fonts, canvas, cache),
            Screen::HifzSurahs { cursor, juz } => self.render_surahs(idx, &cat, *cursor, *juz, fonts, canvas, cache),
            Screen::HifzItem { surah, from, cursor } => match cat.containing(*surah, *from) {
                Some(p) => self.render_item(idx, p, *cursor, fonts, canvas, cache),
                None => return false,
            },
            Screen::HifzLessonPick { surah, from, to, field, cursor } => self.render_lesson_picker(idx, *surah, *from, *to, *field, *cursor, fonts, canvas, cache),
            Screen::HifzLesson { surah, from, to, cursor } => self.render_lesson(idx, *surah, *from, *to, *cursor, fonts, canvas, cache),
            Screen::HifzGoal { cursor } => self.render_goal(&cat, *cursor, fonts, canvas, cache),
            Screen::HifzKnown { cursor, picked, .. } => self.render_known(idx, &cat, *cursor, *picked, fonts, canvas, cache),
            Screen::HifzGrade { cursor } => self.render_grade(idx, *cursor, fonts, canvas, cache),
            Screen::HifzStamp { cursor } => self.render_stamp(idx, &cat, *cursor, fonts, canvas, cache),
            Screen::HifzCelebrate { surah, from, .. } => match cat.containing(*surah, *from) {
                Some(p) => self.render_celebrate(idx, &cat, p, fonts, canvas, cache),
                None => return false,
            },
            Screen::HifzDone => self.render_done(idx, &cat, canvas),
            Screen::HifzRewards { cursor } => self.render_rewards(&cat, *cursor, fonts, canvas, cache),
            Screen::HifzSetup { step, cursor } => self.render_setup(&cat, *step, *cursor, fonts, canvas, cache),
            Screen::HifzTarget { step, cursor, pick } => self.render_target(idx, &cat, *step, *cursor, *pick, fonts, canvas, cache),
            _ => return false,
        }
        true
    }

    /// "10 of 37 surahs", or "120 of 604 pages" for a set cut by pages.
    fn tally_text(&self, cat: &Catalog) -> String {
        let h = &self.state.hifz;
        let t = h.tally(cat);
        if h.by_surah(cat) {
            format!("{} of {} surahs", t.parts, t.of)
        } else {
            let total: f32 = h.order(cat).iter().map(|p| p.size).sum();
            format!("{} of {} pages", libm::roundf(t.pages) as u32, libm::roundf(total) as u32)
        }
    }

    /// What a reward counts: surahs in a set of whole surahs, else parts.
    fn unit(&self, cat: &Catalog, n: u16) -> &'static str {
        match (self.state.hifz.by_surah(cat), n == 1) {
            (true, true) => "surah",
            (true, false) => "surahs",
            (false, true) => "part",
            (false, false) => "parts",
        }
    }

    /// Memorize: the day's rows, the ways in, and notes on the week and the
    /// next reward, the week as seven marks.
    #[allow(clippy::too_many_arguments)]
    fn render_home(&self, idx: &PackIndex<'_>, cat: &Catalog, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let rows = self.home_rows(cat);
        let h = &self.state.hifz;
        let target = self.target_value(idx, cat);
        let goal = self.target_note(idx, cat);
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Memorize");
        ui.page(cursor as u16, rows.len() as u16);
        for (i, row) in rows.iter().enumerate() {
            let r = i as u16;
            ui.preference_outline(r, i as u8 == cursor);
            match *row {
                HomeRow::Lesson => {
                    let v = h.lesson.map(|l| format!("{}, {}", Self::surah_name(idx, l.surah), ayah_range(l.from, l.to))).unwrap_or_else(|| String::from("Choose a surah and a few ayat to begin"));
                    ui.preference_row(r, if h.lesson.is_some() { "Continue lesson" } else { "Start a lesson" }, &v);
                }
                HomeRow::Review(k) => {
                    let remaining = h.plan(cat, self.today()).reviews().count();
                    let ayat_n = cat.find(k).map_or(0, |p| p.ayat());
                    ui.preference_row(r, "Start next review", &format!("{remaining} left: {}, {}", Self::key_name(idx, cat, k), ayat(ayat_n)));
                }
                HomeRow::Done => {
                    let v = if self.today().is_some() { "Nothing scheduled. Tap to practise any part" } else { "Set the clock for reviews; tap to practise" };
                    ui.preference_row(r, "Review / practise", v);
                }
                HomeRow::Map => ui.preference_row(r, "Progress map", &format!("{} memorized", self.tally_text(cat))),
                HomeRow::Surahs => ui.preference_row(r, if h.by_surah(cat) { "My surahs" } else { "My pages" }, "Choose any part to read, practise or review"),
                HomeRow::SetLesson => {
                    let v = match (h.lesson, h.next_new(cat)) {
                        (Some(_), _) => String::from("change or clear it"),
                        (None, Some(p)) => format!("next: {}", Self::part_name(idx, p)),
                        (None, None) => String::from("the whole set is learned"),
                    };
                    ui.preference_row(r, "Choose / change lesson", &v);
                }
                HomeRow::Target => ui.preference_row(r, "Next goal", &target),
                HomeRow::Goal => {
                    let v = match (h.goal, self.today()) {
                        (Some((_, end)), Some(t)) => format!("finish by {}", short_date(end, t)),
                        _ => String::from(set_name(h)),
                    };
                    ui.preference_row(r, "Settings & goals", &v);
                }
                HomeRow::Setup => ui.preference_row(r, "Setup guide", "The set, the goal and the pace, step by step"),
            }
        }
        let n = rows.len() as u16;
        let mut notes: Vec<String> = Vec::new();
        if let Some(t) = self.today() {
            let days = h.week(t).iter().filter(|&&d| d).count();
            notes.push(format!("This week: {days} of {} days.", h.week_target));
        }
        // The near goal's pace takes the place of the how-to line below.
        let running = goal.is_some();
        notes.extend(goal);
        if let Some((r, left)) = h.next_reward(cat) {
            notes.push(format!("{} more {} to: {}", left, self.unit(cat, left), r.text));
        }
        if h.entries.is_empty() && h.lesson.is_none() {
            notes.push(String::from("New here? The Setup guide asks what to memorize, what you know and your goal, then starts a lesson."));
        } else {
            let plan = h.plan(cat, self.today());
            let left = plan.reviews().count();
            notes.push(if left == 0 && !plan.done.is_empty() { format!("Reviews today: all {} done.", plan.done.len()) } else { format!("Reviews today: {} done, {left} left.", plan.done.len()) });
            if !running {
                notes.push(String::from(if h.listener {
                    "Review: recite to your listener, who taps each word that slips, then Done."
                } else {
                    "Review: recite from memory, tap to reveal each ayah, then say how it went."
                }));
            }
        }
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(n, &refs);
        // Week marks beside the first note.
        if let Some(t) = self.today().filter(|_| !ui.hidden(n)) {
            let (x, y, w, _) = ui.row_rect(n);
            let size = 12;
            let x0 = x + w - 14 - 7 * (size + 6);
            for (i, &d) in h.week(t).iter().enumerate() {
                let bx = x0 + i as i32 * (size + 6);
                if d {
                    ui.canvas.fill_rect(bx, y + 6, size, size, 255);
                } else {
                    ui.canvas.stroke_rect(bx, y + 6, size, size, 1, 200);
                }
            }
        }
    }

    /// The set's parts (or a juz's) as a paged list: name, stage, freshness.
    #[allow(clippy::too_many_arguments)]
    fn render_surahs(&self, idx: &PackIndex<'_>, cat: &Catalog, cursor: u16, juz: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let parts = self.list_parts(cat, juz);
        let today = self.today();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        let title = match (juz, h.by_surah(cat)) {
            (0, true) => String::from("My surahs"),
            (0, false) => String::from("My pages"),
            (j, _) => format!("Juz {j}"),
        };
        ui.title(&title);
        let rows = self.rows();
        let n = parts.len() as u16;
        let first = cursor - cursor % rows.max(1);
        for r in 0..rows {
            let i = first + r;
            if i >= n {
                break;
            }
            let p = parts[i as usize];
            let e = h.entry_of(&p);
            ui.row(r, i == cursor);
            let lesson = h.lesson.is_some_and(|l| l.surah == p.surah && l.to >= p.from && l.from <= p.to);
            let label = if p.whole() { format!("{}. {}", p.surah, Self::surah_name(idx, p.surah)) } else { format!("{}, page {}", Self::part_name(idx, &p), p.page) };
            let (_, _, _, row_h) = ui.row_rect(r);
            let status = if row_h >= 44 { stage_text(&e, today, lesson) } else { stage_short(&e, today, lesson) };
            ui.hifz_surah_row(r, idx, p.surah, &label, &status, e.shade(today));
        }
        ui.footer(first, n);
    }

    /// A part's screen: its actions, then where it stands, when it is due and
    /// the words to watch.
    #[allow(clippy::too_many_arguments)]
    fn render_item(&self, idx: &PackIndex<'_>, p: &Part, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let e = h.entry_of(p);
        let today = self.today();
        let rows = self.item_rows(p);
        let mut ui = Ui::new(self, fonts, canvas, cache);
        let title = if p.whole() { format!("{}. {}", p.surah, Self::surah_name(idx, p.surah)) } else { Self::part_name(idx, p) };
        ui.title(&title);
        ui.page(cursor as u16, rows.len() as u16);
        for (i, (_, label)) in rows.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.menu_row(i as u16, label, false);
        }
        let mut notes: Vec<String> = Vec::new();
        let lesson = h.lesson.is_some_and(|l| l.surah == p.surah && l.to >= p.from && l.from <= p.to);
        let place = if p.page > 0 { format!(", page {}, juz {}", p.page, p.juz) } else { String::new() };
        notes.push(format!("{} ({}{place}).", capitalized(&stage_text(&e, today, lesson)), ayat(p.ayat())));
        if let (Some(last), Some(t)) = (e.last, today) {
            if e.stage.reviewed() {
                let next = last + e.interval() - t;
                let when = match next {
                    i32::MIN..=0 => String::from("due today"),
                    1 => String::from("due tomorrow"),
                    n => format!("due in {n} days"),
                };
                notes.push(format!("Last reviewed {}; {when}.", days_ago(t - last)));
            }
        }
        if !e.weak.is_empty() {
            let mut ayahs: Vec<u16> = e.weak.iter().map(|w| w.ayah).collect();
            ayahs.sort_unstable();
            ayahs.dedup();
            let list: Vec<String> = ayahs.iter().take(8).map(|a| format!("{a}")).collect();
            notes.push(format!("Words to watch in ayah {}.", list.join(", ")));
        }
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(rows.len() as u16, &refs);
    }

    /// The lesson screen: the surah and the ayat to step, set or clear.
    #[allow(clippy::too_many_arguments)]
    fn render_lesson(&self, idx: &PackIndex<'_>, s: u8, from: u16, to: u16, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Choose lesson");
        ui.page(cursor as u16, 5);
        let values = [format!("{} >", Self::surah_name(idx, s)), format!("{from} >"), format!("{to} >")];
        for (i, (label, v)) in ["Surah", "From ayah", "To ayah"].iter().zip(values.iter()).enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.label_row(i as u16, label, Some(v.as_str()));
        }
        ui.preference_outline(3, cursor == 3);
        ui.menu_row(3, "Set this lesson", false);
        ui.preference_outline(4, cursor == 4);
        ui.menu_row(4, "No lesson", false);
        let first = format!("{} has {}; this lesson is {}.", Self::surah_name(idx, s), ayat(ayah_count(s)), ayat(to - from + 1));
        ui.notes(5, &[first.as_str(), "Tap a field to choose from a list. Set this lesson when ready; it comes first on Memorize."]);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_lesson_picker(&self, idx: &PackIndex<'_>, surah: u8, from: u16, to: u16, field: u8, cursor: u16, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let order: Vec<u8> = self.state.hifz.surahs().collect();
        let len = match field { 0 => order.len() as u16, 1 => ayah_count(surah), _ => ayah_count(surah) - from + 1 };
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title(match field { 0 => "Choose surah", 1 => "Choose first ayah", _ => "Choose last ayah" });
        let rows = self.rows();
        let first = cursor - cursor % rows;
        for r in 0..rows.min(len - first) {
            let i = first + r;
            let (label, detail) = if field == 0 {
                let s = order[i as usize];
                (format!("{}. {}", s, Self::surah_name(idx, s)), if s == surah { String::from("Current surah") } else { ayat(ayah_count(s)) })
            } else {
                let a = i + if field == 1 { 1 } else { from };
                (format!("Ayah {a}"), if a == if field == 1 { from } else { to } { String::from("Current selection") } else { Self::surah_name(idx, surah) })
            };
            ui.preference_outline(r, i == cursor);
            ui.label_row(r, &label, Some(&detail));
        }
        ui.footer(first, len);
    }

    /// Settings & goals: the set, the finish date, the review a day, days a
    /// week, who checks the reviews, what is known already, the name and
    /// rewards, the sleep screen; notes on the pace and the row selected.
    fn render_goal(&self, cat: &Catalog, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let today = self.today();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Settings & goals");
        ui.page(cursor as u16, GOAL_ROWS.len() as u16);
        let finish = match (h.goal, today) {
            (Some((_, end)), Some(t)) => short_date(end, t),
            (Some(_), None) => String::from("Set clock to see deadline"),
            _ => String::from("No deadline"),
        };
        let known = h.entries.iter().filter(|e| e.stage == Stage::Memorized).count();
        let rewards = match (h.name.is_empty(), h.rewards.len()) {
            (true, 0) => String::from("Set a name and rewards to earn"),
            (true, n) => format!("{n} {}", if n == 1 { "reward" } else { "rewards" }),
            (false, n) => format!("{}, {n} {}", h.name, if n == 1 { "reward" } else { "rewards" }),
        };
        let values = [
            String::from(set_name(h)),
            finish,
            pages_text(h.budget),
            format!("{} days (weekly target)", h.week_target),
            String::from(if h.listener { "a listener (parent, teacher)" } else { "me, on my own" }),
            if known == 0 { String::from(if h.by_surah(cat) { "Select surahs you already know" } else { "Select juz you already know" }) } else { format!("{known} parts memorized") },
            rewards,
            String::from(self.sleep_screen_label()),
        ];
        for (i, label) in GOAL_ROWS.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            // Rows that open a screen have a chevron; the rest step in place.
            let opens = matches!(i as u8, GOAL_KNOWN | GOAL_REWARDS);
            let value = if opens { values[i].clone() } else { format!("< {} >", values[i]) };
            ui.value_row(i as u16, label, &value, opens);
        }
        let mut notes: Vec<String> = Vec::new();
        notes.push(String::from(match cursor {
            GOAL_SET => "Your learning set. What you have memorized is kept when you change it.",
            GOAL_FINISH => "An optional deadline for the whole set, in months from today. For a nearer one, see Next goal on Memorize.",
            GOAL_BUDGET => "About this much to review each day. A whole part may be a little more.",
            GOAL_WEEK => "Days of practice to aim for in any seven days. A missed day breaks nothing.",
            GOAL_CHECK => "A listener follows the text and taps the words that slip; on your own, you recite and check each ayah.",
            GOAL_KNOWN => "Tick what you know from before; its reviews are spread over the coming weeks.",
            GOAL_REWARDS => "The name on the celebration screen, and rewards earned as parts are memorized.",
            _ => "What shows while the reader sleeps. Memorize shows the lesson, reviews and goal.",
        }));
        if let Some(g) = today.and_then(|t| h.goal_status(cat, t)) {
            notes.push(if g.done >= g.total {
                String::from("Goal complete. Keep it fresh with regular reviews.")
            } else if g.days_left <= 0 {
                String::from("The deadline has passed. Change Finish by to set a new one.")
            } else {
                let ahead = g.ahead();
                let pace = if ahead.abs() < 0.25 {
                    String::from("right on pace")
                } else if ahead > 0.0 {
                    format!("{} ahead", pages_text(libm::roundf(ahead * 4.0) as u16))
                } else {
                    format!("{} behind", pages_text(libm::roundf(-ahead * 4.0) as u16))
                };
                format!("{} memorized, {pace}. About {} a week finishes on time.", self.tally_text(cat), pages_text(libm::ceilf(g.per_week * 4.0) as u16))
            });
        }
        if !matches!(cursor, GOAL_KNOWN | GOAL_REWARDS) {
            notes.push(String::from(if self.caps.buttons_only { "Prev / Next change it. Saved as you go." } else { "Tap the left or right side to change. Saved as you go." }));
        }
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(GOAL_ROWS.len() as u16, &refs);
    }

    /// The setup guide: the step's question as the title, its answers as
    /// rows, and a note on what the answer means.
    fn render_setup(&self, cat: &Catalog, step: u8, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let rows = self.setup_rows(cat, step);
        let today = self.today();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title(match step {
            SETUP_SET => "1. What to memorize",
            SETUP_KNOWN => "2. Know some already?",
            SETUP_FINISH => "3. Finish by",
            SETUP_BUDGET => "4. Review each day",
            SETUP_WEEK => "5. Practice days",
            SETUP_CHECK => "6. Who checks reviews",
            _ => "All set",
        });
        ui.page(cursor as u16, rows.len() as u16);
        for (i, label) in rows.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.menu_row(i as u16, label, false);
        }
        let mut notes: Vec<String> = Vec::new();
        match step {
            SETUP_SET => notes.push(String::from("Choose what you are memorizing and the order you learn it in. Most children begin Juz Amma from An-Nas.")),
            SETUP_KNOWN => {
                let known = h.tally(cat).parts;
                if known > 0 {
                    notes.push(format!("{} memorized so far.", self.tally_text(cat)));
                }
                notes.push(String::from("What you know from before joins your reviews, spread over the coming weeks so it is not all due at once."));
            }
            SETUP_FINISH => notes.push(String::from("A deadline shows the pace it needs and whether you are ahead or behind. No deadline: learn at your own pace.")),
            SETUP_BUDGET => notes.push(String::from("How much old memorization to review each day. Just beginning: 1 or 2 pages. With several juz memorized: 10 or 20.")),
            SETUP_WEEK => notes.push(String::from("Days of practice to aim for in any seven days. A missed day breaks nothing.")),
            SETUP_CHECK => notes.push(String::from("On your own: the words are hidden, you recite, check each ayah and say how it went. A listener follows the text and taps the words that slip.")),
            _ => {
                let finish = match (h.goal, today) {
                    (Some((_, end)), Some(t)) => format!("finish by {}", short_date(end, t)),
                    _ => String::from("no deadline"),
                };
                notes.push(format!("{}, {finish}.", set_name(h)));
                notes.push(format!("Review {} a day, {} days a week, checked by {}.", pages_text(h.budget), h.week_target, if h.listener { "a listener" } else { "you" }));
                notes.push(String::from("All of it can be changed in Settings & goals."));
            }
        }
        if step != SETUP_DONE {
            notes.push(String::from(if step == SETUP_SET { "Step 1 of 6. Back leaves the guide; it stays on Memorize." } else { "Back goes to the step before." }));
        }
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(rows.len() as u16, &refs);
    }

    /// Next goal: how far to get, then by when; each answer a row with a
    /// line under it, and notes on the goal in effect.
    #[allow(clippy::too_many_arguments)]
    fn render_target(&self, idx: &PackIndex<'_>, cat: &Catalog, step: u8, cursor: u8, pick: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let rows = self.target_rows(idx, cat, step, pick);
        let view = self.target_view(idx, cat);
        let today = self.today();
        let mut notes: Vec<String> = Vec::new();
        if step == 0 {
            match (&view, view.as_ref().and_then(|v| v.status), today) {
                (Some(v), Some(s), _) if s.reached() => notes.push(format!("{} reached, masha'Allah! Choose the next goal.", capitalized(&v.name))),
                (Some(v), Some(s), _) if s.pace.days_left < 0 => notes.push(format!("The day for {} has passed with {}. Choose it again with a new day, or another.", v.name, v.count(&s))),
                (Some(v), Some(s), Some(t)) => notes.push(format!("Now: {} by {}, {}. A new choice starts from today.", v.name, short_date(v.end, t), v.count(&s))),
                _ => {}
            }
            notes.push(String::from(if rows.len() > 1 { "A goal you can reach soon: choose how far to get, then the day to get there by." } else { "The whole set is memorized: nothing is left to aim for here." }));
        } else if let Some(s) = h.stretches(cat).get(pick as usize) {
            let unit = h.span(cat, s.from, s.to).map_or(Unit::Mixed, |ps| Unit::of(&ps));
            let size = capitalized(&amount(unit, s.parts, s.pages));
            notes.push(if unit == Unit::Surahs { format!("{size} to memorize, {} in all.", amount(Unit::Mixed, s.parts, s.pages)) } else { format!("{size} to memorize.") });
            notes.push(String::from("Choose a day you can keep. Memorize and the sleep screen show the pace, and it can be changed whenever you like."));
        }
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title(if step == 0 { "Next goal" } else { "By when?" });
        ui.page(cursor as u16, rows.len() as u16);
        for (i, (label, value)) in rows.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.preference_row(i as u16, label, value);
        }
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(rows.len() as u16, &refs);
    }

    /// Name & rewards: the learner's name, each reward with the count it
    /// is earned at, and a row to add one.
    fn render_rewards(&self, cat: &Catalog, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let rows = self.reward_rows();
        let cursor = cursor.min(rows - 1);
        let have = h.tally(cat).parts;
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Name & rewards");
        ui.page(cursor as u16, rows as u16);
        ui.preference_outline(0, cursor == 0);
        ui.preference_row(0, "Learner's name", if h.name.is_empty() { "Tap to set it" } else { h.name.as_str() });
        for (i, r) in h.rewards.iter().enumerate() {
            let row = i as u16 + 1;
            ui.preference_outline(row, row == cursor as u16);
            let earned = if r.at <= have { ", earned" } else { "" };
            ui.value_row(row, &r.text, &format!("< at {} {}{earned} >", r.at, self.unit(cat, r.at)), false);
        }
        let n = h.rewards.len() as u16;
        if h.rewards.len() < REWARDS_KEPT {
            ui.preference_outline(n + 1, cursor as u16 == n + 1);
            ui.menu_row(n + 1, "Add a reward", false);
        }
        if ui.paged() || (rows as u16) + 2 <= self.rows() {
            let step = if self.caps.buttons_only { "Prev / Next move a reward sooner or later; below 1 takes it off." } else { "Tap a reward's left side for sooner, its right for later; below 1 takes it off." };
            let now = format!("{} memorized now.", self.tally_text(cat));
            ui.notes(rows as u16, &[step, now.as_str()]);
        }
    }

    /// The day's reviews all done, full screen: how many, the week, the
    /// tally and the next reward.
    fn render_done(&self, idx: &PackIndex<'_>, cat: &Catalog, canvas: &mut Canvas) {
        let c = self.ui_cfg();
        let h = &self.state.hifz;
        let today = self.today();
        let (cx, w, hh) = (c.width as i32 / 2, c.width as i32, c.height as i32);
        let big = (w / 12).clamp(24, 68) as f32;
        let mid = (w / 22).clamp(14, 36) as f32;
        let small = (mid * 0.7).max(12.0);
        let m = c.margin_left as i32 + 10;
        canvas.stroke_rounded_rect(m, c.margin_top as i32 + 10, w - 2 * m, hh - c.margin_top as i32 - c.margin_bottom as i32 - 20, 18, 4, 255);
        canvas.stroke_rounded_rect(m + 10, c.margin_top as i32 + 20, w - 2 * m - 20, hh - c.margin_top as i32 - c.margin_bottom as i32 - 40, 12, 1, 255);
        let mut y = hh as f32 * 0.2;
        centred(canvas, "Done for today!", cx, y, big, 255);
        y += big * 1.7;
        if !h.name.is_empty() {
            centred(canvas, &format!("Well done, {}", h.name), cx, y, mid, 200);
            y += mid * 1.8;
        }
        let done = h.plan(cat, today).done.len();
        centred(canvas, &format!("{done} {} today", if done == 1 { "review" } else { "reviews" }), cx, y, mid, 255);
        y += mid * 2.4;
        if let Some(t) = today {
            // The week, today's square last.
            let week = h.week(t);
            let sq = (mid * 1.1) as i32;
            let gap = sq / 2;
            let x0 = cx - (7 * sq + 6 * gap) / 2;
            for (i, &d) in week.iter().enumerate() {
                let bx = x0 + i as i32 * (sq + gap);
                if d {
                    canvas.fill_rect(bx, y as i32, sq, sq, 255);
                } else {
                    canvas.stroke_rect(bx, y as i32, sq, sq, 2, 200);
                }
            }
            y += sq as f32 + mid * 0.8;
            let days = week.iter().filter(|&&d| d).count();
            centred(canvas, &format!("This week: {days} of {} days", h.week_target), cx, y, small, 200);
            y += small * 2.6;
        }
        centred(canvas, &format!("{} memorized", self.tally_text(cat)), cx, y, mid, 255);
        y += mid * 1.8;
        if let Some(line) = today.and_then(|t| self.target_view(idx, cat)?.line(t)) {
            centred(canvas, &line, cx, y, small, 200);
            y += small * 1.8;
        }
        if let Some((r, left)) = h.next_reward(cat) {
            for line in wrap(&format!("{} more {} to: {}", left, self.unit(cat, left), r.text), small, (w - 2 * m - 60) as f32).into_iter().take(2) {
                centred(canvas, &line, cx, y, small, 200);
                y += small * 1.5;
            }
        }
        if h.lesson.is_some() {
            centred(canvas, "The lesson is waiting on Memorize.", cx, y + small, small, 200);
        }
        let go_on = if self.caps.buttons_only { "Press Select to go on" } else { "Tap to go on" };
        centred(canvas, go_on, cx, (hh - c.margin_bottom as i32) as f32 - small * 3.0, small, 160);
    }

    /// "Already memorized": the rows to tick, each with how much of it is
    /// memorized, and the row that adds the ticked ones.
    #[allow(clippy::too_many_arguments)]
    fn render_known(&self, idx: &PackIndex<'_>, cat: &Catalog, cursor: u16, picked: u64, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let rows = self.known_rows(cat);
        // Pages of each row, and how many of them are memorized.
        let of = |k: &Known, p: &Part| match *k {
            Known::Surah(s) => p.surah == s,
            Known::Juz(j) => p.juz == j,
        };
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Already memorized");
        let shown = self.rows();
        let n = rows.len() as u16;
        let first = cursor - cursor % shown.max(1);
        for r in 0..shown {
            let i = first + r;
            if i > n {
                break;
            }
            ui.row(r, i == cursor);
            if i == n {
                let k = picked.count_ones();
                let what = match (rows.first(), k) {
                    (Some(Known::Surah(_)), 1) => "surah",
                    (Some(Known::Surah(_)), _) => "surahs",
                    _ => "juz",
                };
                let label = if k == 0 { String::from("Tick what you know, then add it") } else { format!("Add {k} {what} to my reviews") };
                ui.menu_row(r, &label, false);
                continue;
            }
            let k = rows[i as usize];
            let (mut size, mut done) = (0f32, 0f32);
            for p in cat.parts.iter().filter(|p| of(&k, p)) {
                size += p.size;
                if h.memorized(p) {
                    done += p.size;
                }
            }
            let status = if done >= size - 0.05 {
                String::from("memorized")
            } else if done > 0.05 {
                format!("{} of {} pages", libm::roundf(done) as u32, libm::roundf(size).max(1.0) as u32)
            } else {
                String::new()
            };
            let label = match k {
                Known::Surah(s) => format!("{s}. {}", Self::surah_name(idx, s)),
                Known::Juz(j) => format!("Juz {j}"),
            };
            ui.check_row(r, &label, &status, picked & (1 << i) != 0 || done >= size - 0.05);
        }
        ui.footer(first, n + 1);
    }

    /// The grade screen after a recitation from memory.
    fn render_grade(&self, idx: &PackIndex<'_>, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let name = self.session.as_ref().map(|s| Self::surah_name(idx, s.surah)).unwrap_or_default();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title(&format!("How did {name} go?"));
        ui.page(cursor as u16, 4);
        for (i, label) in ["No mistakes", "A slip or two", "I needed help", "Don't count it"].iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.menu_row(i as u16, label, false);
        }
        ui.notes(4, &["Be honest: a part that needed help comes back sooner, which is how it sticks."]);
    }

    /// The stamp screen after a listening session, with the slips caught.
    #[allow(clippy::too_many_arguments)]
    fn render_stamp(&self, idx: &PackIndex<'_>, cat: &Catalog, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let rows = self.stamp_rows(cat);
        let s = self.session.clone();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title(&s.as_ref().map(|s| format!("{}, {}", Self::surah_name(idx, s.surah), ayah_range(s.from, s.to))).unwrap_or_default());
        ui.page(cursor as u16, rows.len() as u16);
        for (i, (_, label)) in rows.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.menu_row(i as u16, label, false);
        }
        let mut notes: Vec<String> = Vec::new();
        if let Some(s) = &s {
            if s.marks.is_empty() {
                notes.push(String::from("No slips caught."));
            } else {
                // "Slips in ayah 2, 3 (x2), 5."
                let mut ayahs: Vec<u16> = s.marks.iter().map(|w| w.ayah).collect();
                ayahs.sort_unstable();
                let mut list: Vec<String> = Vec::new();
                for (i, a) in ayahs.iter().enumerate() {
                    if i > 0 && ayahs[i - 1] == *a {
                        continue;
                    }
                    let n = ayahs.iter().filter(|x| *x == a).count();
                    list.push(if n > 1 { format!("{a} (x{n})") } else { format!("{a}") });
                }
                let more = if list.len() > 10 { ", ..." } else { "" };
                list.truncate(10);
                notes.push(format!("Slips in ayah {}{more}.", list.join(", ")));
                notes.push(String::from("They are kept as words to watch: boxed on the page in practice and at the next listening."));
            }
        }
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(rows.len() as u16, &refs);
    }

    /// The mountain's stones in learning order: the set's parts, or its juz
    /// when there are too many parts to draw.
    fn stones(&self, cat: &Catalog) -> Vec<Stone> {
        let order = self.state.hifz.order(cat);
        if order.len() <= MAP_PARTS {
            return order.into_iter().map(|p| Stone::Part(*p)).collect();
        }
        let mut juz: Vec<u8> = Vec::new();
        for p in order {
            if !juz.contains(&p.juz) {
                juz.push(p.juz);
            }
        }
        juz.into_iter().map(Stone::Juz).collect()
    }

    /// Where the stones go on a `w`×`h` area at (`x0`, `y0`): (stone, x, y,
    /// w, h), the first in learning order at the bottom right, climbing in
    /// rows that turn at each end.
    fn stone_rects(stones: &[Stone], cols: i32, area: (i32, i32, i32, i32), gap: i32, aspect: f32) -> Vec<(Stone, i32, i32, i32, i32)> {
        let (x0, y0, w, h) = area;
        let n = stones.len().max(1) as i32;
        let rows = (n + cols - 1) / cols;
        let cw = (w - gap * (cols - 1)) / cols;
        let rh = ((h - gap * (rows - 1)) / rows.max(1)).min((cw as f32 * aspect) as i32).max(8);
        let bottom = y0 + h;
        stones
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let i = i as i32;
                let (row, k) = (i / cols, i % cols);
                let col = if row % 2 == 0 { cols - 1 - k } else { k };
                (s, x0 + col * (cw + gap), bottom - (row + 1) * rh - row * gap, cw, rh)
            })
            .collect()
    }

    /// The in-app mountain's layout.
    fn map_layout(&self, cat: &Catalog) -> Vec<(Stone, i32, i32, i32, i32)> {
        let c = self.ui_cfg();
        let stones = self.stones(cat);
        let wide = c.width > c.height;
        let cols = match (stones.len(), wide) {
            (n, false) if n <= 40 => 5,
            (_, false) => 6,
            (n, true) if n <= 40 => 8,
            (_, true) => 10,
        };
        let (left, right) = (c.margin_left as i32 + 8, (c.width - c.margin_right) as i32 - 8);
        let top = c.margin_top as i32 + (c.height as i32 / 8);
        let bottom = (c.height - c.margin_bottom) as i32 - (c.height as i32 / 14);
        let gap = ((right - left) / cols / 10).max(4);
        Self::stone_rects(&stones, cols, (left, top, right - left, bottom - top), gap, 1.1)
    }

    /// The stone of the in-app mountain under (`x`, `y`).
    fn stone_at(&self, cat: &Catalog, x: u16, y: u16) -> Option<Stone> {
        let (x, y) = (x as i32, y as i32);
        self.map_layout(cat).into_iter().find(|&(_, tx, ty, tw, th)| x >= tx && x < tx + tw && y >= ty && y < ty + th).map(|t| t.0)
    }

    /// A juz of the set as a stone: its pages memorized (a share of its
    /// size), the stalest of them, whether any wait to be heard, and the
    /// next part to learn is in it.
    fn juz_state(&self, cat: &Catalog, j: u8, today: Option<crate::hifz::Day>) -> (f32, Option<Shade>, bool) {
        let h = &self.state.hifz;
        let (mut size, mut done, mut worst, mut ready) = (0f32, 0f32, None, false);
        for p in cat.parts.iter().filter(|p| p.juz == j) {
            size += p.size;
            if let Some(e) = h.record(p.key()) {
                match e.stage {
                    Stage::Memorized => {
                        done += p.size;
                        worst = worst.max(e.shade(today));
                    }
                    Stage::Ready => ready = true,
                    _ => {}
                }
            }
        }
        ((done / size.max(0.01)).min(1.0), worst, ready)
    }

    /// The mountain, full screen: the tally, the path, and each stone shaded by
    /// its freshness, the next part to learn marked.
    fn render_map(&self, idx: &PackIndex<'_>, cat: &Catalog, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let c = self.ui_cfg();
        let h = &self.state.hifz;
        let today = self.today();
        let tiles = self.map_layout(cat);
        let (cx, w) = (c.width as i32 / 2, c.width as i32);
        let top = c.margin_top as i32 + 10;
        let big = (w / 16).clamp(18, 44) as f32;
        let small = (big * 0.55).max(12.0);
        centred(canvas, "Recite and rise", cx, top as f32, big, 255);
        centred(canvas, &format!("{}, {} ayat", self.tally_text(cat), h.tally(cat).ayat), cx, top as f32 + big * 1.35, small, 200);
        // The path behind the stones, centre to centre.
        for pair in tiles.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (ax, ay) = (a.1 + a.3 / 2, a.2 + a.4 / 2);
            let (bx, by) = (b.1 + b.3 / 2, b.2 + b.4 / 2);
            let t = 3;
            if ay == by {
                canvas.fill_rect(ax.min(bx), ay - t / 2, (ax - bx).abs(), t, 120);
            } else {
                canvas.fill_rect(ax - t / 2, by.min(ay), t, (ay - by).abs(), 120);
            }
        }
        let next = h.next_new(cat).copied();
        for &(stone, x, y, tw, th) in &tiles {
            let r = (tw.min(th) / 6).max(4);
            canvas.fill_rect(x, y, tw, th, 0);
            let band_h = th * 3 / 10;
            let here = match stone {
                Stone::Part(p) => {
                    let e = h.entry_of(&p);
                    stone_body(canvas, (x, y, tw, th), r, band_h, e.stage, e.shade(today), e.learned.saturating_sub(p.from - 1) as f32 / p.ayat().max(1) as f32);
                    let ink = if e.stage == Stage::New { 110 } else { 255 };
                    let area_h = th - band_h - 4;
                    let ns = (area_h as f32 * 0.24).clamp(10.0, 26.0);
                    let name_h = area_h - ns as i32 - 8;
                    draw_surah_glyph(idx, fonts, canvas, cache, p.surah, x + tw / 2, y + 4 + name_h / 2, tw - 12, name_h * 8 / 10, ink);
                    let label = if p.whole() { format!("{}", p.surah) } else { format!("p {}", p.page) };
                    centred(canvas, &label, x + tw / 2, (y + 4 + name_h) as f32, ns, ink);
                    next.is_some_and(|n| n.key() == p.key())
                }
                Stone::Juz(j) => {
                    let (share, worst, ready) = self.juz_state(cat, j, today);
                    juz_body(canvas, (x, y, tw, th), r, band_h, share, worst, ready);
                    let ink = if share > 0.0 || ready { 255 } else { 110 };
                    let ns = ((th - band_h) as f32 * 0.32).clamp(10.0, 30.0);
                    centred(canvas, &format!("Juz {j}"), x + tw / 2, y as f32 + (th - band_h) as f32 / 2.0 - ns / 2.0, ns, ink);
                    next.is_some_and(|n| n.juz == j)
                }
            };
            if here {
                // You are here.
                canvas.stroke_rounded_rect(x - 4, y - 4, tw + 8, th + 8, r + 3, 2, 255);
            }
        }
        let foot = (c.height - c.margin_bottom) as f32 - small * 1.6;
        centred(canvas, "Tap a stone. Reviews keep them dark.", cx, foot - small * 1.3, small, 160);
        centred(canvas, "Star: ready to be heard. Ring: next.", cx, foot, small, 160);
    }

    /// Memorize as the sleep screen, onto `canvas` (cleared first,
    /// portrait, the screen's size): today's plan, a small mountain, the
    /// week and the next reward. Only the built-in UI type: nothing to load.
    pub(super) fn draw_sleep_hifz(&self, idx: &PackIndex<'_>, canvas: &mut Canvas) {
        canvas.clear();
        let cat = Catalog::from_pack(idx);
        let c = self.cfg;
        let (x0, y0) = (c.inset_left as i32, c.inset_top as i32);
        let vw = canvas.width as i32 - x0 - c.inset_right as i32;
        let vh = canvas.height as i32 - y0 - c.inset_bottom as i32;
        // Designed on the X4's 480×800, scaled to the panel.
        let s = (vw as f32 / 480.0).min(vh as f32 / 800.0);
        let px = |v: f32| v * s;
        let h = &self.state.hifz;
        let today = self.today();
        let cx = x0 + vw / 2;
        let m = px(14.0) as i32;
        canvas.stroke_rounded_rect(x0 + m, y0 + m, vw - 2 * m, vh - 2 * m, px(16.0) as i32, px(3.0).max(2.0) as i32, 255);
        canvas.stroke_rounded_rect(x0 + m + px(7.0) as i32, y0 + m + px(7.0) as i32, vw - 2 * m - px(14.0) as i32, vh - 2 * m - px(14.0) as i32, px(10.0) as i32, 1, 255);
        let left = (x0 + m) as f32 + px(26.0);
        let room = vw as f32 - 2.0 * (m as f32 + px(26.0));
        let mut y = y0 as f32 + px(44.0);
        centred(canvas, "Recite and rise", cx, y, px(30.0), 255);
        y += px(40.0);
        if let Some(t) = today {
            centred(canvas, &long_date(t), cx, y, px(15.0), 200);
        }
        y += px(36.0);
        // Today.
        uifont::draw_text_px(canvas, "Today", left, y, px(22.0), 255);
        y += px(34.0);
        let plan = h.plan(&cat, today);
        let mut lines: Vec<String> = Vec::new();
        if let Some(l) = plan.lesson {
            lines.push(format!("New lesson: {}, {}", Self::surah_name(idx, l.surah), ayah_range(l.from, l.to)));
        }
        let remaining = plan.reviews().count();
        lines.push(format!("Reviews: {} completed today, {remaining} left", plan.done.len()));
        if let Some(k) = plan.reviews().next() {
            if let Some(p) = cat.find(k) {
                lines.push(format!("Next: {}, {} (p. {})", Self::surah_name(idx, p.surah), ayah_range(p.from, p.to), p.page));
            }
        } else if today.is_none() {
            lines.push(String::from("Connect Wi-Fi to set the date for reviews."));
        } else if h.entries.is_empty() {
            lines.push(String::from("Open Memorize > Settings & goals to begin."));
        } else {
            lines.push(String::from("No reviews scheduled. Practise any part in Memorize."));
        }
        if plan.lesson.is_none() {
            if let Some(p) = h.next_new(&cat) {
                lines.push(format!("Next to learn: {}, {}", Self::surah_name(idx, p.surah), ayah_range(p.from, p.to)));
            }
        }
        let size = px(17.0);
        // Bound the plan so even a large review queue leaves room for the map.
        for part in lines.iter().flat_map(|line| wrap(line, size, room)).take(7) {
            uifont::draw_text_px(canvas, &part, left, y, size, 255);
            y += size * 1.4;
        }
        y += px(14.0);
        uifont::draw_text_px(canvas, set_name(h), left, y, px(19.0), 255);
        y += px(28.0);
        let legend = if matches!(self.stones(&cat).first(), Some(Stone::Juz(_))) { "Juz numbers" } else if h.by_surah(&cat) { "Surah numbers" } else { "Page numbers" };
        uifont::draw_text_px(canvas, &format!("{legend}: dark = fresh; bold border = due"), left, y, px(12.0), 200);
        y += px(18.0);
        uifont::draw_text_px(canvas, "Light numbers = new; double border = next to learn", left, y, px(12.0), 200);
        y += px(22.0);
        // The mountain, small: numbers in the stones.
        let stones = self.stones(&cat);
        let cols = if stones.len() <= 40 { 8 } else { 6 };
        let rows = (stones.len() as i32 + cols - 1) / cols;
        let gap = px(5.0).max(2.0) as i32;
        let tw = ((room as i32) - gap * (cols - 1)) / cols;
        let th = (tw as f32 * if stones.len() <= 40 { 0.78 } else { 0.6 }) as i32;
        let bottom_room = px(190.0) as i32;
        let available = (y0 + vh - m - bottom_room - y as i32 - px(10.0) as i32).max(rows * 12);
        let th = th.min((available - (rows - 1) * gap) / rows.max(1));
        let grid_h = rows * th + (rows - 1) * gap;
        // Centred between the plan and the lines under it.
        let free_top = y as i32 + px(10.0) as i32;
        let free_bottom = y0 + vh - m - bottom_room;
        let gy = (free_top + (free_bottom - free_top - grid_h).max(0) / 2).min(free_bottom - grid_h);
        let next = h.next_new(&cat).copied();
        let ns = (th as f32 * 0.42).clamp(9.0, 30.0);
        for (stone, x, ty, w, th) in Self::stone_rects(&stones, cols, (left as i32, gy, room as i32, grid_h), gap, 10.0) {
            let r = (th / 5).max(2);
            let (label, here, fill, outline, text) = match stone {
                Stone::Part(p) => {
                    let e = h.entry_of(&p);
                    let (fill, text) = sleep_fill(e.stage, e.shade(today));
                    let label = if p.whole() { format!("{}", p.surah) } else { format!("{}", p.page) };
                    (label, next.is_some_and(|n| n.key() == p.key()), fill, outline_for(e.stage, e.shade(today), th), text)
                }
                Stone::Juz(j) => {
                    let (share, worst, ready) = self.juz_state(&cat, j, today);
                    let stage = if share >= 0.999 {
                        Stage::Memorized
                    } else if share > 0.0 || ready {
                        Stage::Learning
                    } else {
                        Stage::New
                    };
                    let (fill, text) = if stage == Stage::Memorized { sleep_fill(stage, worst) } else { (0, if stage == Stage::New { 110 } else { 255 }) };
                    (format!("{j}"), next.is_some_and(|n| n.juz == j), fill, outline_for(stage, worst, th), text)
                }
            };
            if fill > 0 {
                crate::vector::Path::rect(x as f32, ty as f32, w as f32, th as f32).fill(canvas, fill, crate::vector::Mode::Over);
            }
            canvas.stroke_rounded_rect(x, ty, w, th, r, outline.0, outline.1);
            if let Stone::Juz(j) = stone {
                let (share, _, _) = self.juz_state(&cat, j, today);
                if share > 0.0 && share < 0.999 {
                    canvas.fill_rect(x + 2, ty + th - th / 5 - 1, ((w - 4) as f32 * share) as i32, th / 5, 170);
                }
            } else if let Stone::Part(p) = stone {
                let e = h.entry_of(&p);
                if e.stage == Stage::Learning {
                    let part = e.learned.saturating_sub(p.from - 1) as i32 * (w - 4) / p.ayat().max(1) as i32;
                    canvas.fill_rect(x + 2, ty + th - th / 5 - 1, part, th / 5, 170);
                }
            }
            centred(canvas, &label, x + w / 2, ty as f32 + (th as f32 - ns) / 2.0 - 1.0, ns, text);
            if here {
                canvas.stroke_rounded_rect(x - 3, ty - 3, w + 6, th + 6, r + 2, 2, 255);
            }
        }
        // The week, the count, the next reward.
        let mut y = (gy + grid_h) as f32 + px(26.0);
        if let Some(t) = today {
            let days = h.week(t).iter().filter(|&&d| d).count();
            let label = format!("This week: {days} of {} days", h.week_target);
            uifont::draw_text_px(canvas, &label, left, y, px(17.0), 255);
            let sq = px(15.0) as i32;
            let sx = (left + room) as i32 - 7 * (sq + px(6.0) as i32);
            for (i, &d) in h.week(t).iter().enumerate() {
                let bx = sx + i as i32 * (sq + px(6.0) as i32);
                if d {
                    canvas.fill_rect(bx, y as i32 + 2, sq, sq, 255);
                } else {
                    canvas.stroke_rect(bx, y as i32 + 2, sq, sq, 1, 200);
                }
            }
            y += px(30.0);
        }
        uifont::draw_text_px(canvas, &format!("{} memorized", self.tally_text(&cat)), left, y, px(17.0), 255);
        y += px(30.0);
        // The near goal when there is one, else the whole set's deadline.
        if let Some(line) = today.and_then(|t| self.target_view(idx, &cat)?.line(t)) {
            for part in wrap(&line, px(15.0), room).into_iter().take(2) {
                uifont::draw_text_px(canvas, &part, left, y, px(15.0), 255);
                y += px(22.0);
            }
        } else if let Some((_, end)) = h.goal {
            if let Some(t) = today {
                let status = h.goal_status(&cat, t).unwrap();
                let text = if status.done >= status.total {
                    String::from("Goal complete. Keep it fresh with review.")
                } else if status.days_left <= 0 {
                    String::from("Deadline reached. Adjust it in Settings & goals.")
                } else {
                    format!("Goal: {} | {} / week", short_date(end, t), pages_text(libm::ceilf(status.per_week * 4.0) as u16))
                };
                for part in wrap(&text, px(15.0), room) {
                    uifont::draw_text_px(canvas, &part, left, y, px(15.0), 255);
                    y += px(22.0);
                }
            }
        } else {
            uifont::draw_text_px(canvas, "Set a goal in Memorize > Next goal", left, y, px(14.0), 200);
            y += px(24.0);
        }
        if let Some((r, left_n)) = h.next_reward(&cat) {
            let text = format!("{} more {} to: {}", left_n, self.unit(&cat, left_n), r.text);
            for part in wrap(&text, px(17.0), room).into_iter().take(2) {
                uifont::draw_text_px(canvas, &part, left, y, px(17.0), 200);
                y += px(25.0);
            }
        }
    }

    /// A stamp celebrated, full screen: the learner, the part, the day, the
    /// tally and the reward earned or next.
    fn render_celebrate(&self, idx: &PackIndex<'_>, cat: &Catalog, p: &Part, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let c = self.ui_cfg();
        let h = &self.state.hifz;
        let (cx, w, hh) = (c.width as i32 / 2, c.width as i32, c.height as i32);
        let big = (w / 11).clamp(24, 72) as f32;
        let mid = (w / 22).clamp(14, 36) as f32;
        let small = (mid * 0.7).max(12.0);
        // A double frame.
        let m = c.margin_left as i32 + 10;
        canvas.stroke_rounded_rect(m, c.margin_top as i32 + 10, w - 2 * m, hh - c.margin_top as i32 - c.margin_bottom as i32 - 20, 18, 4, 255);
        canvas.stroke_rounded_rect(m + 10, c.margin_top as i32 + 20, w - 2 * m - 20, hh - c.margin_top as i32 - c.margin_bottom as i32 - 40, 12, 1, 255);
        let mut y = hh as f32 * 0.14;
        centred(canvas, "Masha'Allah!", cx, y, big, 255);
        y += big * 1.6;
        let who = if h.name.is_empty() { String::from("You have memorized") } else { format!("{} has memorized", h.name) };
        centred(canvas, &who, cx, y, mid, 200);
        y += mid * 1.8;
        let gh = hh / 7;
        draw_surah_glyph(idx, fonts, canvas, cache, p.surah, cx, y as i32 + gh / 2, w * 2 / 3, gh, 255);
        y += gh as f32 + mid * 0.8;
        let what = if p.whole() { format!("Surah {} ({})", Self::surah_name(idx, p.surah), ayat(p.ayat())) } else { format!("{}, {}", Self::surah_name(idx, p.surah), ayah_range(p.from, p.to)) };
        centred(canvas, &what, cx, y, mid, 255);
        y += mid * 2.0;
        if let Some(t) = self.today() {
            centred(canvas, &long_date(t), cx, y, small, 200);
            y += small * 1.8;
        }
        centred(canvas, &self.tally_text(cat), cx, y, mid, 255);
        y += mid * 1.8;
        if self.target_reached_by(cat, p.surah, p.from) {
            if let Some(v) = self.target_view(idx, cat) {
                let early = match v.status.map_or(0, |s| s.pace.days_left) {
                    i32::MIN..=0 => String::new(),
                    1 => String::from(", a day early"),
                    n => format!(", {n} days early"),
                };
                centred(canvas, &format!("Goal reached: {}{early}!", v.name), cx, y, mid, 255);
                y += mid * 1.8;
            }
        }
        let have = h.tally(cat).parts;
        if let Some(r) = h.last_reward(cat).filter(|r| r.at == have) {
            centred(canvas, &format!("Reward earned: {}", r.text), cx, y, mid, 255);
            y += mid * 1.6;
        } else if let Some((r, left)) = h.next_reward(cat) {
            centred(canvas, &format!("{} more to: {}", left, r.text), cx, y, small, 200);
            y += small * 1.6;
        }
        for i in 0..5 {
            let sx = cx + (i - 2) * (big as i32);
            crate::vector::star8(sx as f32, y + big * 0.6, big * 0.28, 0.0).fill(canvas, if i == 2 { 255 } else { 170 }, crate::vector::Mode::Over);
        }
        let go_on = if self.caps.buttons_only { "Press Select to go on" } else { "Tap to go on" };
        centred(canvas, go_on, cx, (hh - c.margin_bottom as i32) as f32 - small * 3.0, small, 160);
    }
}

/// A part's stone: the band at its foot shaded by freshness (a learning
/// part's band fills as it is learned), the outline by its stage.
fn stone_body(canvas: &mut Canvas, rect: (i32, i32, i32, i32), r: i32, band_h: i32, stage: Stage, shade: Option<Shade>, learned: f32) {
    let (x, y, tw, th) = rect;
    match (stage, shade) {
        (Stage::Memorized | Stage::Ready, Some(shade)) => {
            let ink = match shade {
                Shade::Fresh => 255,
                Shade::Good => 170,
                Shade::Due => 70,
                Shade::Faded => 0,
            };
            if ink > 0 {
                canvas.fill_rect(x + 2, y + th - band_h, tw - 4, band_h - 2, ink);
            }
            canvas.stroke_rounded_rect(x, y, tw, th, r, if stage == Stage::Memorized { 3 } else { 2 }, 255);
            if stage == Stage::Ready {
                // Waiting for a listener: a star.
                crate::vector::star8((x + tw - r - 6) as f32, (y + r + 6) as f32, (r as f32).clamp(5.0, 9.0), 0.0).fill(canvas, 170, crate::vector::Mode::Over);
            }
        }
        (Stage::Learning, _) => {
            canvas.stroke_rect(x + 2, y + th - band_h, tw - 4, band_h - 2, 1, 170);
            canvas.fill_rect(x + 2, y + th - band_h, ((tw - 4) as f32 * learned.clamp(0.0, 1.0)) as i32, band_h - 2, 170);
            canvas.stroke_rounded_rect(x, y, tw, th, r, 2, 200);
        }
        _ => canvas.stroke_rounded_rect(x, y, tw, th, r, 1, 110),
    }
}

/// A juz's stone: the band fills with the share memorized, shaded by its
/// stalest memorized part.
fn juz_body(canvas: &mut Canvas, rect: (i32, i32, i32, i32), r: i32, band_h: i32, share: f32, worst: Option<Shade>, ready: bool) {
    let (x, y, tw, th) = rect;
    let ink = match worst {
        Some(Shade::Fresh) | None => 255,
        Some(Shade::Good) => 170,
        Some(Shade::Due) => 70,
        Some(Shade::Faded) => 40,
    };
    if share > 0.0 {
        canvas.stroke_rect(x + 2, y + th - band_h, tw - 4, band_h - 2, 1, 170);
        canvas.fill_rect(x + 2, y + th - band_h, ((tw - 4) as f32 * share) as i32, band_h - 2, ink);
    }
    let thick = if share >= 0.999 { 3 } else if share > 0.0 { 2 } else { 1 };
    canvas.stroke_rounded_rect(x, y, tw, th, r, thick, if share > 0.0 { 255 } else { 110 });
    if ready {
        crate::vector::star8((x + tw - r - 6) as f32, (y + r + 6) as f32, (r as f32).clamp(5.0, 9.0), 0.0).fill(canvas, 170, crate::vector::Mode::Over);
    }
}

/// The sleep screen's stone fill and number ink: black, dark gray, or none
/// (light gray dithers on the X4's four tones, so a fading stone is an
/// outline).
fn sleep_fill(stage: Stage, shade: Option<Shade>) -> (u8, u8) {
    match (stage, shade) {
        (Stage::Memorized | Stage::Ready, Some(Shade::Fresh)) => (255, 0),
        (Stage::Memorized | Stage::Ready, Some(Shade::Good)) => (170, 0),
        (Stage::Memorized | Stage::Ready, _) => (0, 255),
        (Stage::Learning, _) => (0, 255),
        _ => (0, 110),
    }
}

/// The sleep screen's stone outline: (thickness, ink).
fn outline_for(stage: Stage, shade: Option<Shade>, th: i32) -> (i32, u8) {
    match (stage, shade) {
        (Stage::New, _) => (1, 110),
        (Stage::Learning, _) => (2, 200),
        (_, Some(Shade::Due)) => ((th / 9).max(3), 255),
        _ => (2, 255),
    }
}

impl Ui<'_> {
    /// A part of the set: its calligraphic name on the right, number and
    /// Latin name with its stage on the left, a swatch of its freshness.
    fn hifz_surah_row(&mut self, r: u16, idx: &PackIndex<'_>, s: u8, label: &str, status: &str, shade: Option<Shade>) {
        let (x, y, w, h) = self.row_rect(r);
        let small = UI_ZOOM - 1;
        let sw = (h / 3).clamp(8, 18);
        let sx = x + 12;
        let sy = y + h / 2 - sw / 2;
        match shade {
            Some(Shade::Fresh) => self.canvas.fill_rect(sx, sy, sw, sw, 255),
            Some(Shade::Good) => self.canvas.fill_rect(sx, sy, sw, sw, 170),
            Some(Shade::Due) => self.canvas.stroke_rect(sx, sy, sw, sw, 3, 255),
            Some(Shade::Faded) => self.canvas.stroke_rect(sx, sy, sw, sw, 1, 255),
            None => {}
        }
        let tx = sx + sw + 12;
        let two = h >= 44;
        let name_w = (w / 3).max(40);
        let room = w - (tx - x) - name_w - 12;
        if two {
            uifont::draw_text(self.canvas, &uifont::fit(label, small, room), tx, y + 5, small, 255);
            uifont::draw_text(self.canvas, &uifont::fit(status, small, room), tx, y + h - 7 * small as i32 - 6, small, 170);
        } else {
            let line = format!("{label}  {status}");
            uifont::draw_text(self.canvas, &uifont::fit(&line, small, room), tx, y + h / 2 - 7 * small as i32 / 2, small, 255);
        }
        let right = x + w - 12;
        draw_surah_glyph(idx, self.fonts, self.canvas, self.cache, s, right - name_w / 2, y + h / 2, name_w, (h as f32 * 0.7) as i32, 255);
    }

    /// A label, a status after it and a box on the right, ticked or not.
    fn check_row(&mut self, r: u16, label: &str, status: &str, checked: bool) {
        let (x, y, w, h) = self.row_rect(r);
        let ty = y + h / 2 - (7 * UI_ZOOM as i32) / 2;
        uifont::draw_text(self.canvas, label, x + 14, ty, UI_ZOOM, 255);
        let small = UI_ZOOM - 1;
        let lw = uifont::text_width(label, UI_ZOOM) as i32;
        let bs = (h * 5 / 10).clamp(14, 30);
        let (bx, by) = (x + w - 14 - bs, y + h / 2 - bs / 2);
        let room = bx - (x + 14 + lw + 16) - 12;
        uifont::draw_text(self.canvas, &uifont::fit(status, small, room), x + 14 + lw + 16, y + h / 2 - (7 * small as i32) / 2, small, 170);
        self.canvas.stroke_rect(bx, by, bs, bs, 2, 255);
        if checked {
            self.canvas.fill_rect(bx + 4, by + 4, bs - 8, bs - 8, 255);
        }
    }
}

/// Surah `s`'s calligraphic name centred on (`cx`, `cy`) within `w` × `h`.
#[allow(clippy::too_many_arguments)]
fn draw_surah_glyph(idx: &PackIndex<'_>, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache, s: u8, cx: i32, cy: i32, w: i32, h: i32, ink: u8) {
    let Some(face) = fonts.face(FONT_ID_SURAH_NAMES) else { return };
    let Ok(rec) = idx.surah(s as u16) else { return };
    if rec.name_glyph == 0 || w <= 0 || h <= 0 {
        return;
    }
    let gid = GlyphId(rec.name_glyph);
    let Some(bb) = face.glyph_bounding_box(gid) else { return };
    let (bw, bh) = ((bb.x_max - bb.x_min).max(1) as f32, (bb.y_max - bb.y_min).max(1) as f32);
    let scale = (w as f32 / bw).min(h as f32 / bh);
    let x = cx as f32 - (bb.x_min as f32 + bw / 2.0) * scale;
    let y = cy as f32 + (bb.y_min as f32 + bh / 2.0) * scale;
    cache.draw_ink(canvas, face, FONT_ID_SURAH_NAMES, rec.name_glyph, scale, x, y, ink);
}

/// UI text centred on `cx`, its box `size` px tall with the top at `y`.
fn centred(canvas: &mut Canvas, text: &str, cx: i32, y: f32, size: f32, cov: u8) {
    let w = uifont::text_width_px(text, size);
    uifont::draw_text_px(canvas, text, cx as f32 - w / 2.0, y, size, cov);
}

/// The set as Goal & pace names it.
fn set_name(h: &Hifz) -> &'static str {
    h.set_index().map_or("surahs chosen", |i| SETS[i].3)
}

/// `quarters` quarter pages: "half a page", "2 pages", "20 pages (a juz)".
fn pages_text(quarters: u16) -> String {
    let whole = quarters / 4;
    let frac = match quarters % 4 {
        0 => "",
        1 => " 1/4",
        2 => " 1/2",
        _ => " 3/4",
    };
    match quarters {
        0 => String::from("nothing"),
        1 => String::from("a quarter page"),
        2 => String::from("half a page"),
        4 => String::from("1 page"),
        80 => String::from("20 pages (a juz)"),
        160 => String::from("40 pages (2 juz)"),
        _ if whole == 0 => format!("{} page", frac.trim()),
        _ => format!("{whole}{frac} pages"),
    }
}

/// How much a stretch is: "3 surahs", "5 pages" (a page of a surah
/// each), or for some of each their length, to the whole page from one up
/// and the quarter below ("12 pages", "half a page").
fn amount(unit: Unit, parts: u16, pages: f32) -> String {
    match unit {
        Unit::Surahs => format!("{parts} {}", if parts == 1 { "surah" } else { "surahs" }),
        Unit::Pages => format!("{parts} {}", if parts == 1 { "page" } else { "pages" }),
        Unit::Mixed if pages >= 1.0 => pages_text(libm::roundf(pages) as u16 * 4),
        Unit::Mixed => pages_text((libm::roundf(pages * 4.0) as u16).max(1)),
    }
}

/// The pace `parts` parts (`pages` pages) in `days` days ask for: "a surah
/// every 4 days", "about half a page a week". None for a single surah,
/// which has no pace but its day.
fn rate_text(unit: Unit, parts: u16, pages: f32, days: i32) -> Option<String> {
    let days = days.max(1);
    if unit == Unit::Surahs {
        return match (parts, days / parts.max(1) as i32) {
            (0 | 1, _) => None,
            (n, 0) => Some(format!("{} surahs a day", (n as i32 + days - 1) / days)),
            (_, 1) => Some(String::from("a surah a day")),
            (_, each) => Some(format!("a surah every {each} days")),
        };
    }
    let quarters = |pages: f32| pages_text((libm::ceilf(pages * 4.0) as u16).max(1));
    Some(if days < 7 { format!("about {} a day", quarters(pages / days as f32)) } else { format!("about {} a week", quarters(pages * 7.0 / days as f32)) })
}

/// "3 months", "1 year", "18 months", "2 years".
fn months_text(m: i32) -> String {
    match m {
        12 => String::from("1 year"),
        m if m % 12 == 0 => format!("{} years", m / 12),
        m => format!("{m} months"),
    }
}

/// `text` broken into lines of at most `max_w` pixels at `size`.
fn wrap(text: &str, size: f32, max_w: f32) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        let next = if line.is_empty() { String::from(word) } else { format!("{line} {word}") };
        if !line.is_empty() && uifont::text_width_px(&next, size) > max_w {
            out.push(core::mem::take(&mut line));
            line.push_str(word);
        } else {
            line = next;
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// "ayah 3", "ayat 1-5".
fn ayah_range(from: u16, to: u16) -> String {
    if from == to { format!("ayah {from}") } else { format!("ayat {from}-{to}") }
}

/// "1 ayah", "5 ayat".
fn ayat(n: u16) -> String {
    if n == 1 { String::from("1 ayah") } else { format!("{n} ayat") }
}

/// "no slips", "1 slip", "3 slips".
fn slips(n: usize) -> String {
    match n {
        0 => String::from("no slips"),
        1 => String::from("1 slip"),
        n => format!("{n} slips"),
    }
}

/// Where a part stands, in a few words.
fn stage_text(e: &Entry, today: Option<crate::hifz::Day>, lesson: bool) -> String {
    match e.stage {
        Stage::New if lesson => String::from("the lesson"),
        Stage::New => String::from("not started"),
        Stage::Learning => format!("learning: to ayah {} of {}", e.learned, e.to),
        Stage::Ready => String::from("ready to be heard"),
        Stage::Memorized => match (e.shade(today), today, e.last) {
            (Some(Shade::Due | Shade::Faded), _, _) => String::from("memorized, needs review"),
            (_, Some(t), Some(l)) if t == l => String::from("memorized, reviewed today"),
            _ => String::from("memorized"),
        },
    }
}

/// The same in a word or two, for a list's one-line rows (the swatch
/// beside it shows the freshness).
fn stage_short(e: &Entry, today: Option<crate::hifz::Day>, lesson: bool) -> String {
    match e.stage {
        Stage::New if lesson => String::from("lesson"),
        Stage::New => String::new(),
        Stage::Learning => format!("learning {}/{}", e.learned, e.to),
        Stage::Ready => String::from("to be heard"),
        Stage::Memorized => match (e.shade(today), today, e.last) {
            (Some(Shade::Due | Shade::Faded), _, _) => String::from("review due"),
            (_, Some(t), Some(l)) if t == l => String::from("done today"),
            _ => String::from("memorized"),
        },
    }
}

/// `s` with its first letter in capitals.
fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    let mut out = String::new();
    if let Some(f) = c.next() {
        out.push(f.to_ascii_uppercase());
        out.push_str(c.as_str());
    }
    out
}

/// "today", "yesterday", "5 days ago".
fn days_ago(d: i32) -> String {
    match d {
        i32::MIN..=0 => String::from("today"),
        1 => String::from("yesterday"),
        n => format!("{n} days ago"),
    }
}

/// "Sat 2 Jan".
fn short_date(day: crate::hifz::Day, today: crate::hifz::Day) -> String {
    let d = time::civil_from_days(day as i64);
    let wd = time::weekday_from_days(day as i64) as usize;
    let month = time::MONTHS_EN[(d.month as usize).clamp(1, 12) - 1];
    let mut s = format!("{} {} {}", &time::WEEKDAYS_EN[wd][..3], d.day, &month[..3]);
    if d.year != time::civil_from_days(today as i64).year {
        s.push_str(&format!(" {}", d.year));
    }
    s
}

/// "Saturday 7 November 2026".
fn long_date(day: crate::hifz::Day) -> String {
    let d = time::civil_from_days(day as i64);
    let wd = time::weekday_from_days(day as i64) as usize;
    let month = time::MONTHS_EN[(d.month as usize).clamp(1, 12) - 1];
    format!("{} {} {} {}", time::WEEKDAYS_EN[wd], d.day, month, d.year)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Persisted;
    use alloc::vec;
    use quran_pack::{AyahModel, PackModel, SurahRec, SURAH_AYAHS};

    /// Global index of surah `s`'s first ayah.
    fn first_ayah(s: u8) -> u16 {
        SURAH_AYAHS[..(s - 1) as usize].iter().sum()
    }

    #[test]
    fn dashboard_keeps_settings_and_review_in_place() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        let mut a = app(&idx);
        let rows = a.home_rows(&cat);
        assert_eq!(rows.len(), 8);
        // The day's work first; the goals, the settings and the guide last.
        assert_eq!((rows[0], rows[5], rows[6], rows[7]), (HomeRow::Lesson, HomeRow::Target, HomeRow::Goal, HomeRow::Setup));
        let HomeRow::Review(key) = rows[1] else { panic!("expected review") };
        a.home_activate(&idx, &cat, rows[1]);
        assert_eq!(a.session.as_ref().unwrap().surah, key.surah);
        a.grade(&cat, 0);
        // The day's last review: done for today, then Memorize.
        assert_eq!(a.screen, Screen::HifzDone);
        a.handle(Event::Tap { x: 10, y: 10 }, &idx);
        assert_eq!(a.screen, Screen::Hifz { cursor: 0 });
        assert_eq!(a.home_rows(&cat)[1], HomeRow::Done);
        a.home_activate(&idx, &cat, HomeRow::Done);
        assert!(matches!(a.screen, Screen::HifzSurahs { .. }));
        a.state.hifz.lesson = None;
        a.home_activate(&idx, &cat, HomeRow::Lesson);
        assert!(matches!(a.screen, Screen::HifzLesson { .. }));
    }

    #[test]
    fn settings_can_be_changed_in_both_directions_without_losing_records() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        let mut a = app(&idx);
        let before = a.state.clone();
        for row in [GOAL_SET, GOAL_FINISH, GOAL_BUDGET, GOAL_WEEK, GOAL_CHECK, GOAL_SLEEP] {
            a.screen = Screen::HifzGoal { cursor: row };
            a.handle(Event::Next, &idx);
            a.handle(Event::Prev, &idx);
        }
        assert_eq!(a.state.to_text(), before.to_text());
        for clock in [false, true] {
            a.caps.clock = clock;
            a.goal_step(&cat, GOAL_SLEEP, false);
            assert_eq!(a.state.settings.sleep_screen, super::super::SleepScreen::Hifz);
            a.goal_step(&cat, GOAL_SLEEP, true);
            assert_eq!(a.state.settings.sleep_screen, before.settings.sleep_screen);
        }
        // A clock saved on a reader without one is not in the cycle: going
        // back from it ends (it used to loop for ever).
        a.caps.clock = false;
        a.state.settings.sleep_screen = super::super::SleepScreen::Clock;
        a.goal_step(&cat, GOAL_SLEEP, false);
        assert_eq!(a.state.settings.sleep_screen, super::super::SleepScreen::Hadith);
        a.state.settings.sleep_screen = before.settings.sleep_screen;
        // Looking through the deadlines keeps the day the goal began.
        a.state.hifz.goal = Some((DAY - 30, DAY + 61));
        a.goal_step(&cat, GOAL_FINISH, true);
        assert_eq!(a.state.hifz.goal, Some((DAY - 30, DAY + 91)));
        a.state.hifz.goal = None;
        a.now = None;
        a.goal_step(&cat, GOAL_FINISH, true);
        assert!(matches!(a.screen, Screen::Notice { .. }));
        assert_eq!(a.state.hifz.goal, None);
    }

    /// A due record the pack cannot open as a part (kept from a pack with
    /// other pages) is not planned, and leaves the budget to one it can.
    #[test]
    fn a_review_that_cannot_open_is_not_offered() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        let mut a = app(&idx);
        a.state.hifz.entries.clear();
        let key = PartKey { surah: 2, from: 40 };
        assert!(cat.find(key).is_none());
        a.state.hifz.entries.push(Entry { key, to: 50, stage: Stage::Memorized, learned: 50, level: 3, last: Some(DAY - 60), ..Entry::default() });
        assert!(a.state.hifz.plan(&cat, a.today()).reviews().next().is_none());
        assert_eq!(a.home_rows(&cat)[1], HomeRow::Done);
        // Beside an available due review, it takes none of the budget.
        a.state.hifz.budget = 4;
        let fil = fil(&idx);
        a.state.hifz.listened(&fil, &[], true, Some(DAY - 30));
        // Both old, the unavailable one more overdue: it would have taken
        // the day's one old review.
        a.state.hifz.entries.iter_mut().find(|e| e.key == fil.key()).unwrap().level = 3;
        assert_eq!(a.home_rows(&cat)[1], HomeRow::Review(fil.key()));
        assert!(a.state.hifz.record(key).is_some(), "the record is kept");
    }

    /// Reviews checked by a listener open with the full text; saving the
    /// slips is the review, and the day's last one says so.
    #[test]
    fn a_listener_checks_the_days_reviews() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        let mut a = app(&idx);
        let fil = fil(&idx);
        a.state.hifz.listened(&fil, &[], true, Some(DAY - 3));
        a.screen = Screen::HifzGoal { cursor: GOAL_CHECK };
        a.handle(Event::Select, &idx);
        assert!(a.state.hifz.listener);
        let rows = a.home_rows(&cat);
        assert_eq!(rows[1], HomeRow::Review(fil.key()));
        a.home_activate(&idx, &cat, rows[1]);
        assert!(a.wants_words());
        // Three slips: "Save" is the only answer for a memorized part.
        for word in 1..=3 {
            a.handle(Event::Word { ayah: first_ayah(105), word }, &idx);
        }
        a.handle(Event::Tap { x: 240, y: 4 }, &idx);
        assert_eq!(a.screen, Screen::HifzStamp { cursor: 0 });
        assert_eq!(a.stamp_rows(&cat)[0].0, StampRow::NotYet);
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzDone);
        let e = a.state.hifz.entry_of(&fil);
        assert_eq!((e.level, e.last, e.weak.len()), (0, Some(DAY), 3));
    }

    /// A part not yet memorized heard with many slips: "Not yet" is offered first.
    #[test]
    fn many_slips_offer_not_yet_first() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let fil = fil(&idx);
        let listen = a.item_rows(&fil).iter().position(|r| r.0 == ItemRow::Listen).unwrap() as u8;
        a.screen = Screen::HifzItem { surah: 105, from: 1, cursor: listen };
        a.handle(Event::Select, &idx);
        for word in 1..=3 {
            a.handle(Event::Word { ayah: first_ayah(105), word }, &idx);
        }
        a.handle(Event::Tap { x: 240, y: 4 }, &idx);
        assert_eq!(a.screen, Screen::HifzStamp { cursor: 1 });
    }

    /// A new learner's Memorize opens on the setup guide, which asks a
    /// question a screen and ends on the first lesson.
    #[test]
    fn the_setup_guide_walks_a_new_learner_through() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        let mut a = app(&idx);
        a.state.hifz = Hifz::default();
        let row = a.menu().iter().position(|(id, _)| *id == MenuId::Hifz).unwrap() as u8;
        a.screen = Screen::Menu { cursor: row };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzSetup { step: SETUP_SET, cursor: 0 });
        // Juz Amma from An-Nas; then tick An-Nas as known.
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzSetup { step: SETUP_KNOWN, cursor: 1 });
        a.handle(Event::Up, &idx);
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzKnown { cursor: 0, picked: 0, setup: true });
        a.screen = Screen::HifzKnown { cursor: 37, picked: 1, setup: true };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzSetup { step: SETUP_FINISH, cursor: 0 });
        // Six months, two pages a day, every day, a listener.
        a.screen = Screen::HifzSetup { step: SETUP_FINISH, cursor: 2 };
        a.handle(Event::Select, &idx);
        assert_eq!(a.state.hifz.goal, Some((DAY, DAY + 182)));
        a.screen = Screen::HifzSetup { step: SETUP_BUDGET, cursor: 2 };
        a.handle(Event::Select, &idx);
        a.screen = Screen::HifzSetup { step: SETUP_WEEK, cursor: 4 };
        a.handle(Event::Select, &idx);
        a.screen = Screen::HifzSetup { step: SETUP_CHECK, cursor: 1 };
        a.handle(Event::Select, &idx);
        let h = &a.state.hifz;
        assert_eq!((h.budget, h.week_target, h.listener, h.tally(&cat).parts), (8, 7, true, 1));
        // Back steps back; the last screen leads to the first lesson.
        assert_eq!(a.screen, Screen::HifzSetup { step: SETUP_DONE, cursor: 0 });
        a.handle(Event::Back, &idx);
        assert_eq!(a.screen, Screen::HifzSetup { step: SETUP_CHECK, cursor: 1 });
        a.handle(Event::Select, &idx);
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzLesson { surah: 113, from: 1, to: 3, cursor: 3 });
        assert!(a.state.hifz.setup);
        // Seen once: Memorize opens on its own screen from then on.
        assert_eq!(a.hifz_entry(), Screen::Hifz { cursor: 0 });
        // Without the clock the deadline is skipped.
        a.now = None;
        assert_eq!(a.setup_next(SETUP_KNOWN), SETUP_BUDGET);
    }

    /// Next goal: how far, then by when; the stamp that reaches it leads
    /// to choosing the next; the last row takes it off.
    #[test]
    fn a_near_goal_is_chosen_followed_and_renewed() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        let mut a = app(&idx);
        let part = |s: u8| *cat.containing(s, 1).unwrap();
        assert_eq!(a.target_value(&idx, &cat), "A few surahs or pages, by a day you choose");
        a.back_home(&cat, HomeRow::Target);
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzTarget { step: 0, cursor: 0, pick: 0 });
        // From An-Nas: the next surah, 2, 3, 5, 10 of them, the juz; and
        // "No goal for now".
        let rows = a.target_rows(&idx, &cat, 0, 0);
        let labels: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(labels, ["Next surah", "2 surahs", "3 surahs", "5 surahs", "10 surahs", "Finish Juz 30", "No goal for now"]);
        assert_eq!((rows[0].1.as_str(), rows[2].1.as_str(), rows[5].1.as_str()), ("S114, 6 ayat", "up to S112", "37 surahs, up to S78"));
        // Three surahs, in two weeks.
        a.handle(Event::Down, &idx);
        a.handle(Event::Down, &idx);
        a.handle(Event::Select, &idx);
        assert!(matches!(a.screen, Screen::HifzTarget { step: 1, pick: 2, .. }));
        let when = a.target_rows(&idx, &cat, 1, 2);
        // Three short surahs: up to three weeks, no further.
        assert_eq!(when.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["1 week", "2 weeks", "3 weeks"]);
        // A juz: three weeks to a year.
        let juz = target_days(20.0);
        assert_eq!((juz.len(), juz[0].1, juz[7].1), (8, "3 weeks", "1 year"));
        assert!(when[1].1.ends_with(": a surah every 4 days"), "{}", when[1].1);
        a.screen = Screen::HifzTarget { step: 1, cursor: 1, pick: 2 };
        assert_eq!(a.handle(Event::Select, &idx), Action::Save);
        let t = a.state.hifz.target.unwrap();
        assert_eq!((t.start, t.end, t.from.surah, t.to.surah), (DAY, DAY + 14, 114, 112));
        assert_eq!(a.screen, Screen::Hifz { cursor: 5 });
        assert!(a.target_value(&idx, &cat).ends_with(": 0 of 3 surahs"));
        assert_eq!(a.target_note(&idx, &cat).as_deref(), Some("Goal: 3 surahs to go in 14 days, a surah every 4 days. On pace."));
        // The state file carries it.
        assert_eq!(Persisted::from_text(&a.state.to_text()).hifz.target, Some(t));
        // A stamp inside the goal goes back to Memorize; the one that
        // reaches it goes on to the next goal.
        a.state.hifz.listened(&part(114), &[], true, Some(DAY));
        a.screen = Screen::HifzCelebrate { surah: 114, from: 1, day_done: false };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::Hifz { cursor: 0 });
        for s in [113, 112] {
            a.state.hifz.listened(&part(s), &[], true, Some(DAY));
        }
        assert_eq!(a.target_value(&idx, &cat), "S112 reached! Tap to choose the next");
        assert_eq!(a.target_note(&idx, &cat), None);
        a.screen = Screen::HifzCelebrate { surah: 112, from: 1, day_done: false };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzTarget { step: 0, cursor: 0, pick: 0 });
        // The next ones start after it.
        assert_eq!(a.target_rows(&idx, &cat, 0, 0)[0].1, "S111, 5 ayat");
        // Back from "by when" is "how far"; the last row takes the goal off.
        a.screen = Screen::HifzTarget { step: 1, cursor: 0, pick: 3 };
        a.handle(Event::Back, &idx);
        assert_eq!(a.screen, Screen::HifzTarget { step: 0, cursor: 3, pick: 0 });
        a.screen = Screen::HifzTarget { step: 0, cursor: 6, pick: 0 };
        assert_eq!(a.handle(Event::Select, &idx), Action::Save);
        assert_eq!(a.state.hifz.target, None);
        // Without the clock there is no day to set.
        a.now = None;
        a.home_activate(&idx, &cat, HomeRow::Target);
        assert!(matches!(a.screen, Screen::Notice { .. }));
    }

    /// A set learned page by page is offered pages, and its goal counts them.
    #[test]
    fn a_near_goal_of_a_paged_set_counts_pages() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        let mut a = app(&idx);
        (a.state.hifz.first, a.state.hifz.last, a.state.hifz.downward) = (1, 114, false);
        a.state.hifz.add_known(&[cat.containing(1, 1).unwrap()], Some(DAY));
        let rows = a.target_rows(&idx, &cat, 0, 0);
        let labels: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(labels, ["Next page", "2 pages", "3 pages", "5 pages", "10 pages", "Finish Juz 1", "Finish S2", "No goal for now"], "{rows:?}");
        let five = labels.iter().position(|l| *l == "5 pages").unwrap() as u8;
        a.target_pick(&cat, 0, 0, five);
        a.target_pick(&cat, 1, five, 3);
        assert!(a.target_value(&idx, &cat).ends_with(": 0 of 5 pages"), "{}", a.target_value(&idx, &cat));
        let note = a.target_note(&idx, &cat).unwrap();
        assert!(note.starts_with("Goal: 5 pages to go in 30 days, about ") && note.ends_with(" a week. On pace."), "{note}");
    }

    /// Name & rewards: the keyboard sets the name and adds a reward; a
    /// reward's row moves it, and below 1 takes it off.
    #[test]
    fn the_name_and_rewards_are_set_on_the_reader() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        a.screen = Screen::HifzGoal { cursor: GOAL_REWARDS };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzRewards { cursor: 0 });
        a.handle(Event::Select, &idx);
        assert!(matches!(&a.screen, Screen::Keyboard(k) if k.purpose == KeyboardPurpose::LearnerName));
        assert_eq!(a.hifz_name_typed(" Yusuf "), Action::Save);
        assert_eq!(a.state.hifz.name, "Yusuf");
        // "Add a reward" is the row after the name while there are none.
        a.screen = Screen::HifzRewards { cursor: 1 };
        a.handle(Event::Select, &idx);
        assert!(matches!(&a.screen, Screen::Keyboard(k) if k.purpose == KeyboardPurpose::Reward { at: 5 }));
        a.hifz_reward_typed(5, "Bike ride");
        assert_eq!(a.screen, Screen::HifzRewards { cursor: 1 });
        a.handle(Event::Next, &idx);
        assert_eq!(a.state.hifz.rewards, vec![Reward { at: 6, text: "Bike ride".into() }]);
        a.state.hifz.rewards[0].at = 1;
        a.handle(Event::Prev, &idx);
        assert!(a.state.hifz.rewards.is_empty());
        // The state file carries them.
        a.hifz_reward_typed(3, "Ice cream");
        let again = Persisted::from_text(&a.state.to_text());
        assert_eq!((again.hifz.name.as_str(), again.hifz.rewards.len()), ("Yusuf", 1));
    }

    /// Every surah's record and every ayah's page, roughly as the Madinah
    /// mushaf has them (Al-Fil's ayat 1-3 on page 601, 4-5 on 602).
    fn pack() -> quran_pack::PackBytes {
        let surahs = (1..=114u16)
            .map(|id| SurahRec { id, first_page: 600, last_page: 0, first_ayah: first_ayah(id as u8), ayah_count: SURAH_AYAHS[id as usize - 1], name_glyph: 0, bismillah_pre: false, name: format!("S{id}") })
            .collect();
        let juz_amma = first_ayah(78);
        let page = |g: u16| if g >= juz_amma { 582 + ((g - juz_amma) as u32 * 19 / 564) as u16 } else { 2 + (g as u32 * 580 / juz_amma as u32) as u16 };
        let ayahs = (0..6236u16)
            .map(|g| {
                let (s, a) = quran_pack::ayah_number(g).unwrap();
                let p = if s == 105 { if a <= 3 { 601 } else { 602 } } else { page(g) };
                (g, AyahModel { surah: s as u8, ayah: a, page: p, glyphs: Vec::new() })
            })
            .collect();
        PackModel { surahs, ayahs, ..Default::default() }.serialize()
    }

    const DAY: i32 = 20_400;

    /// On page 50, the clock set, Al-Fil practised to the end yesterday.
    fn app(idx: &PackIndex<'_>) -> App {
        let mut a = App::new(Persisted { page: 50, ..Default::default() });
        a.caps.clock = true;
        a.now = Some(DAY as i64 * 86_400 + 43_200);
        let cat = Catalog::from_pack(idx);
        a.state.hifz.mark_ready(cat.containing(105, 1).unwrap(), Some(DAY - 1));
        a
    }

    /// Al-Fil's part (all five ayat).
    fn fil(idx: &PackIndex<'_>) -> Part {
        *Catalog::from_pack(idx).containing(105, 1).unwrap()
    }

    /// Recite from memory: each tap shows an ayah, the page follows, the grade moves the ladder and the reader goes back to their page.
    #[test]
    fn reciting_from_memory_shows_ayah_by_ayah_and_grades_it() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let cat = Catalog::from_pack(&idx);
        let fil = fil(&idx);
        // Due today: it is on the plan, and opens from Memorize.
        assert!(a.home_rows(&cat).contains(&HomeRow::Review(fil.key())));
        a.screen = Screen::HifzItem { surah: 105, from: 1, cursor: 0 };
        assert_eq!(a.item_rows(&fil)[0].0, ItemRow::Recite);
        a.handle(Event::Select, &idx);
        assert_eq!((a.screen.clone(), a.page()), (Screen::Reading, 601));
        assert_eq!(a.session.as_ref().map(|s| (s.kind, s.shown)), Some((SessionKind::Hidden, 0)));
        // The reader's place is kept, a tap away on the menu.
        assert_eq!(a.state.places.first(), Some(&50));
        assert!(!a.holds_taps());
        let key0 = a.frame_key();
        a.handle(Event::Tap { x: 240, y: 400 }, &idx);
        assert_ne!(a.frame_key(), key0, "a shown ayah is another frame");
        a.handle(Event::Tap { x: 240, y: 400 }, &idx);
        a.handle(Event::Tap { x: 240, y: 400 }, &idx);
        assert_eq!(a.page(), 601);
        // The fourth ayah is over the page: the page follows it.
        a.handle(Event::Tap { x: 240, y: 400 }, &idx);
        assert_eq!((a.page(), a.session.as_ref().unwrap().shown), (602, 4));
        // Back one (a button's Prev) and on again.
        a.handle(Event::Prev, &idx);
        assert_eq!((a.page(), a.session.as_ref().unwrap().shown), (601, 3));
        a.handle(Event::Next, &idx);
        a.handle(Event::Next, &idx);
        // All shown: the next tap asks how it went.
        a.handle(Event::Tap { x: 240, y: 400 }, &idx);
        // The cursor waits on the middle answer; "No mistakes" is one up.
        assert_eq!(a.screen, Screen::HifzGrade { cursor: 1 });
        a.handle(Event::Up, &idx);
        assert_eq!(a.handle(Event::Select, &idx), Action::Save);
        let e = a.state.hifz.entry_of(&fil);
        assert_eq!((e.level, e.last), (1, Some(DAY)));
        assert!(a.session.is_none());
        // It was the day's only review.
        assert_eq!((a.screen.clone(), a.page()), (Screen::HifzDone, 50));
        assert!(!a.home_rows(&cat).contains(&HomeRow::Review(fil.key())));
    }

    /// Stopping a recitation before any ayah is shown records nothing.
    #[test]
    fn stopping_before_anything_shown_counts_nothing() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        a.screen = Screen::HifzItem { surah: 105, from: 1, cursor: 0 };
        a.handle(Event::Select, &idx);
        // The band at the top ends it.
        a.handle(Event::Tap { x: 240, y: 4 }, &idx);
        assert_eq!((a.screen.clone(), a.page()), (Screen::HifzItem { surah: 105, from: 1, cursor: 0 }, 50));
        assert_eq!(a.state.hifz.entry_of(&fil(&idx)).level, 0);
    }

    /// A new reward is never past the set's last part, and none is offered
    /// once the whole set is memorized.
    #[test]
    fn a_new_reward_stays_within_the_set() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        let mut a = app(&idx);
        let t = a.state.hifz.tally(&cat);
        a.state.hifz.rewards.push(Reward { at: t.of, text: "Trip".into() });
        a.screen = Screen::HifzRewards { cursor: 2 };
        a.handle(Event::Select, &idx);
        assert!(matches!(&a.screen, Screen::Keyboard(k) if k.purpose == KeyboardPurpose::Reward { at: t.of }), "{:?}", a.screen);
        let parts: Vec<Part> = a.state.hifz.order(&cat).into_iter().copied().collect();
        let refs: Vec<&Part> = parts.iter().collect();
        a.state.hifz.add_known(&refs, Some(DAY));
        a.screen = Screen::HifzRewards { cursor: 2 };
        assert_eq!(a.handle(Event::Select, &idx), Action::None);
        assert_eq!(a.screen, Screen::HifzRewards { cursor: 2 });
    }

    /// A word to watch noted since changes the session's frame key.
    #[test]
    fn the_session_key_follows_the_words_to_watch() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let fil = fil(&idx);
        let listen = a.item_rows(&fil).iter().position(|r| r.0 == ItemRow::Listen).unwrap() as u8;
        a.screen = Screen::HifzItem { surah: 105, from: 1, cursor: listen };
        a.handle(Event::Select, &idx);
        let before = a.session_key();
        a.state.hifz.listened(&fil, &[WordRef { ayah: 2, word: 1 }], false, Some(DAY));
        assert_ne!(a.session_key(), before);
    }

    /// Listen & stamp: word taps mark and unmark slips, the stamp memorizes the part and keeps the slips.
    #[test]
    fn a_listener_marks_words_and_stamps_the_part() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let fil = fil(&idx);
        let listen = a.item_rows(&fil).iter().position(|r| r.0 == ItemRow::Listen).unwrap() as u8;
        a.screen = Screen::HifzItem { surah: 105, from: 1, cursor: listen };
        a.handle(Event::Select, &idx);
        assert!(a.wants_words());
        let word = Event::Word { ayah: first_ayah(105) + 1, word: 2 };
        a.handle(word, &idx);
        a.handle(word, &idx);
        assert!(a.session.as_ref().unwrap().marks.is_empty(), "a second tap takes the mark off");
        a.handle(word, &idx);
        // A word of another surah is not this session's.
        a.handle(Event::Word { ayah: first_ayah(104), word: 1 }, &idx);
        // Plain taps on the page do nothing while listening.
        a.handle(Event::Tap { x: 240, y: 400 }, &idx);
        assert_eq!(a.session.as_ref().unwrap().marks, vec![WordRef { ayah: 2, word: 2 }]);
        a.handle(Event::Tap { x: 240, y: 4 }, &idx);
        assert_eq!(a.screen, Screen::HifzStamp { cursor: 0 });
        let cat = Catalog::from_pack(&idx);
        assert_eq!(a.stamp_rows(&cat)[0].0, StampRow::Stamp);
        a.handle(Event::Select, &idx);
        // It was the day's one review: the celebration, then the day's end.
        assert_eq!((a.screen.clone(), a.page()), (Screen::HifzCelebrate { surah: 105, from: 1, day_done: true }, 50));
        let e = a.state.hifz.entry_of(&fil);
        assert_eq!((e.stage, e.stamped), (Stage::Memorized, Some(DAY)));
        assert_eq!(e.weak, vec![WordRef { ayah: 2, word: 2 }]);
        a.handle(Event::Tap { x: 10, y: 10 }, &idx);
        assert_eq!(a.screen, Screen::HifzDone);
        // Any input goes on to Memorize.
        a.handle(Event::Tap { x: 10, y: 10 }, &idx);
        assert_eq!(a.screen, Screen::Hifz { cursor: 0 });
    }

    /// The lesson screen steps the ayat and sets the lesson, which then leads Memorize.
    #[test]
    fn the_lesson_is_set_from_its_screen() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let cat = Catalog::from_pack(&idx);
        a.screen = Screen::HifzLesson { surah: 104, from: 1, to: 3, cursor: 2 };
        a.handle(Event::Next, &idx);
        assert_eq!(a.screen, Screen::HifzLesson { surah: 104, from: 1, to: 4, cursor: 2 });
        a.screen = Screen::HifzLesson { surah: 104, from: 1, to: 4, cursor: 3 };
        a.handle(Event::Select, &idx);
        assert_eq!(a.state.hifz.lesson.map(|l| (l.surah, l.from, l.to)), Some((104, 1, 4)));
        assert_eq!(a.home_rows(&cat)[0], HomeRow::Lesson);
        let p = *cat.containing(104, 1).unwrap();
        assert_eq!(a.item_rows(&p)[1].0, ItemRow::TestLesson);
    }

    #[test]
    fn lesson_picker_pages_selects_and_cancels_without_saving() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let draft = Screen::HifzLesson { surah: 104, from: 2, to: 4, cursor: 0 };
        a.screen = draft.clone();
        let saved = a.state.hifz.lesson;
        a.handle(Event::Select, &idx);
        let original = a.screen.clone();
        assert!(matches!(original, Screen::HifzLessonPick { field: 0, .. }));
        a.handle(Event::Scroll { forward: true }, &idx);
        assert_ne!(a.screen, original);
        a.handle(Event::Back, &idx);
        assert_eq!(a.screen, draft);
        a.handle(Event::Select, &idx);
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, draft, "reselecting a surah preserves the draft range");
        a.handle(Event::Select, &idx);
        a.screen = Screen::HifzLessonPick { surah: 104, from: 2, to: 4, field: 0, cursor: 0 };
        a.handle(Event::Select, &idx);
        assert!(matches!(a.screen, Screen::HifzLesson { surah: 114, from: 1, to: 3, .. }));
        assert_eq!(a.state.hifz.lesson, saved);
    }

    #[test]
    fn lesson_ayah_picker_keeps_the_range_valid() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        a.screen = Screen::HifzLessonPick { surah: 2, from: 1, to: 3, field: 1, cursor: 285 };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzLesson { surah: 2, from: 286, to: 286, cursor: 1 });
        a.handle(Event::Down, &idx);
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzLessonPick { surah: 2, from: 286, to: 286, field: 2, cursor: 0 });
        a.handle(Event::Scroll { forward: true }, &idx);
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzLesson { surah: 2, from: 286, to: 286, cursor: 2 });
    }

    /// Memorize opens from the menu and goes back to it.
    #[test]
    fn memorize_is_on_the_menu() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        a.screen = Screen::Menu { cursor: 0 };
        let row = a.menu().iter().position(|(id, _)| *id == MenuId::Hifz).unwrap() as u8;
        a.screen = Screen::Menu { cursor: row };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::Hifz { cursor: 0 });
        a.handle(Event::Back, &idx);
        assert_eq!(a.screen, Screen::Menu { cursor: row });
    }

    /// Sideways, Memorize and Settings & goals keep finger-sized rows and
    /// page: the footer turns the page, a row on page two is its own entry.
    #[test]
    fn sideways_memorize_screens_page() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        a.caps.sideways = true;
        a.state.settings.sideways = crate::app::Sideways::Left;
        let row_y = |a: &App, r: u16| (a.ui_cfg().margin_top as f32 + a.row_h() * (1.2 + r as f32 + 0.5)) as u16;
        a.screen = Screen::HifzGoal { cursor: 0 };
        let rows = a.rows();
        assert!(a.row_h() >= crate::app::MIN_ROW_H && (GOAL_ROWS.len() as u16) > rows, "row {} rows {rows}", a.row_h());
        let right = a.base().width as u16 - 40;
        a.handle(Event::Tap { x: right, y: row_y(&a, rows) }, &idx);
        assert_eq!(a.screen, Screen::HifzGoal { cursor: rows as u8 });
        a.handle(Event::Tap { x: 40, y: row_y(&a, rows) }, &idx);
        assert_eq!(a.screen, Screen::HifzGoal { cursor: 0 });
        // The last row, on the last page, steps its own value.
        let last = GOAL_ROWS.len() as u16 - 1;
        a.screen = Screen::HifzGoal { cursor: rows as u8 };
        let before = a.state.settings.sleep_screen;
        a.handle(Event::Tap { x: right, y: row_y(&a, last % rows) }, &idx);
        assert_eq!(a.screen, Screen::HifzGoal { cursor: last as u8 });
        assert_ne!(a.state.settings.sleep_screen, before);
        // Memorize's home pages the same way; Down walks onto page two.
        a.screen = Screen::Hifz { cursor: 0 };
        let cat = Catalog::from_pack(&idx);
        assert!(a.home_rows(&cat).len() as u16 > a.rows());
        for _ in 0..a.rows() {
            a.handle(Event::Down, &idx);
        }
        assert_eq!(a.screen, Screen::Hifz { cursor: a.rows() as u8 });
    }

    /// For Juz Amma, "Already memorized" ticks surahs and adds them, none due at once.
    #[test]
    fn known_surahs_are_ticked_and_added() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let cat = Catalog::from_pack(&idx);
        // Goal & pace → Already memorized: Juz Amma's surahs, An-Nas first.
        a.screen = Screen::HifzGoal { cursor: GOAL_KNOWN };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzKnown { cursor: 0, picked: 0, setup: false });
        assert_eq!(a.known_rows(&cat)[..2], [Known::Surah(114), Known::Surah(113)]);
        // Tick An-Nas, Al-Falaq and Al-Ikhlas, then add them.
        for i in 0..3u16 {
            let picked = match &a.screen {
                Screen::HifzKnown { picked, .. } => *picked,
                _ => panic!(),
            };
            a.screen = Screen::HifzKnown { cursor: i, picked, setup: false };
            a.handle(Event::Select, &idx);
        }
        a.screen = Screen::HifzKnown { cursor: 37, picked: 0b111, setup: false };
        assert_eq!(a.handle(Event::Select, &idx), Action::Save);
        assert_eq!(a.screen, Screen::HifzGoal { cursor: GOAL_KNOWN });
        assert_eq!(a.state.hifz.tally(&cat).parts, 3);
        // What is memorized now stays ticked: its row no longer toggles.
        a.screen = Screen::HifzKnown { cursor: 0, picked: 0, setup: false };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::HifzKnown { cursor: 0, picked: 0, setup: false });
        // Known from before: on the rotation, none of it due today.
        let plan = a.state.hifz.plan(&cat, a.today());
        assert!(plan.reviews().all(|k| k == fil(&idx).key()), "{:?}", plan);
    }

    /// For the whole Quran, "Already memorized" ticks juz and memorizes their parts.
    #[test]
    fn known_juz_are_ticked_for_a_big_set() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let cat = Catalog::from_pack(&idx);
        a.state.hifz.first = 1;
        a.state.hifz.downward = false;
        assert_eq!(a.known_rows(&cat).len(), 30);
        // Juz 1 and 30.
        a.screen = Screen::HifzKnown { cursor: 30, picked: (1 << 29) | 1, setup: false };
        assert_eq!(a.handle(Event::Select, &idx), Action::Save);
        let bq = cat.containing(2, 1).unwrap();
        assert_eq!(a.state.hifz.entry_of(bq).stage, Stage::Memorized);
        assert_eq!(a.state.hifz.entry_of(cat.containing(114, 1).unwrap()).stage, Stage::Memorized);
        assert_eq!(a.state.hifz.entry_of(cat.containing(3, 100).unwrap()).stage, Stage::New);
    }

    /// A whole-Quran set draws juz stones; a stone lists its pages.
    #[test]
    fn a_whole_quran_set_draws_juz_and_lists_pages() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app(&idx);
        let cat = Catalog::from_pack(&idx);
        // Goal & pace → Memorizing, round to "The Quran, from Al-Baqarah".
        a.screen = Screen::HifzGoal { cursor: 0 };
        for _ in 0..3 {
            a.handle(Event::Select, &idx);
        }
        assert_eq!(set_name(&a.state.hifz), "The Quran, from Al-Baqarah");
        let stones = a.stones(&cat);
        assert_eq!((stones.len(), stones[0], stones[29]), (30, Stone::Juz(1), Stone::Juz(30)));
        // The next to learn is Al-Fatiha, then Al-Baqarah's first page.
        assert_eq!(a.state.hifz.next_new(&cat).map(|p| p.surah), Some(1));
        assert_eq!(a.next_lesson(&cat).0, 1);
        // A tap on Juz 1's stone lists its pages.
        let (_, x, y, w, h) = a.map_layout(&cat)[0];
        a.screen = Screen::HifzMap;
        a.handle(Event::Tap { x: (x + w / 2) as u16, y: (y + h / 2) as u16 }, &idx);
        assert!(matches!(a.screen, Screen::HifzSurahs { juz: 1, .. }), "{:?}", a.screen);
        assert!(a.list_parts(&cat, 1).iter().any(|p| p.surah == 2 && !p.whole()));
    }

    /// A first-build record is fitted to the pages at the first event, once, and saved.
    #[test]
    fn old_surah_records_are_fitted_at_the_first_event() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let cat = Catalog::from_pack(&idx);
        // A first-build state file with Al-Baqarah memorized as one record.
        let mut a = App::new(Persisted::from_text(&format!("page=50\nhifz_set=1,114,up\nhifz_surah=2,memorized,286,3,{},-,\n", DAY - 2)));
        assert_eq!(a.state.hifz.entries.len(), 1);
        // The first event fits it to the pages and asks for a save.
        assert_eq!(a.handle(Event::Up, &idx), Action::Save);
        let pages: Vec<&Part> = cat.of_surah(2).collect();
        assert!(pages.len() > 1);
        assert_eq!(a.state.hifz.entries.len(), pages.len());
        assert!(pages.iter().all(|p| a.state.hifz.entry_of(p).stage == Stage::Memorized));
        // Once a run.
        assert_eq!(a.handle(Event::Up, &idx), Action::None);
    }

    /// The first event's save after a fit carries a magnified line moved by
    /// that event too.
    #[test]
    fn the_fit_save_keeps_the_zoom() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = App::new(Persisted::from_text(&format!("page=50\nhifz_set=1,114,up\nhifz_surah=2,memorized,286,3,{},-,\n", DAY - 2)));
        // A line magnified, not yet in the saved state.
        a.zoom = Some(crate::app::Zoom { line: 4, forward: true });
        assert_eq!(a.handle(Event::Up, &idx), Action::Save);
        assert_eq!(a.state.zoom, a.zoom);
        assert!(a.state.zoom.is_some());
    }

    /// Review amounts read as people say them.
    #[test]
    fn pages_read_well() {
        assert_eq!(pages_text(2), "half a page");
        assert_eq!(pages_text(4), "1 page");
        assert_eq!(pages_text(6), "1 1/2 pages");
        assert_eq!(pages_text(8), "2 pages");
        assert_eq!(pages_text(80), "20 pages (a juz)");
        assert_eq!(pages_text(3), "3/4 page");
    }
}
