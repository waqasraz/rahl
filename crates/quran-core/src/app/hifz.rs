//! Memorize: the screens over [`crate::hifz`].
//!
//! - **Memorize** (`Screen::Hifz`): today's plan (the lesson, the reviews
//!   due) and the ways in: the mountain, the list of surahs, the lesson
//!   from class, the goal.
//! - **The mountain** (`Screen::HifzMap`): the set as a path climbed from
//!   its first surah in learning order (An-Nas) to its last (An-Naba),
//!   each surah a stone in the gray its freshness has ([`Shade`]).
//! - **A surah** (`Screen::HifzItem`): practise it, have it heard, say it
//!   was prayed with, start over.
//! - **Sessions** run on the reading screen itself, so the page is drawn,
//!   turned and cached as ever: [`Session`] hides the surah's words (all of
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

use super::{Action, App, Confirm, Event, MenuId, Screen, Ui, UI_ZOOM};
use crate::cache::GlyphCache;
use crate::canvas::Canvas;
use crate::fonts::FontSource;
use crate::hifz::{ayah_count, Grade, Shade, Stage, WordRef};
use crate::layout::{LayoutConfig, PageLayout};
use crate::time;
use crate::uifont;

/// Ink of the text around a session's part (other surahs, other ayat).
const FAINT: u8 = 60;
/// Ink of the line marking a hidden word's place.
const HIDDEN_LINE: u8 = 110;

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
    /// The part: ayat `from..=to` of the surah.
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
    fn total(&self) -> u16 {
        self.to - self.from + 1
    }

    /// Ayah `a` (of the surah) is in the part.
    fn covers(&self, a: u16) -> bool {
        (self.from..=self.to).contains(&a)
    }

    /// The part is the whole surah.
    fn whole(&self) -> bool {
        self.from == 1 && self.to == ayah_count(self.surah)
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

/// The rows of the Memorize screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeRow {
    Lesson,
    Review(u8),
    /// Nothing due: the day's work is done.
    Done,
    Map,
    Surahs,
    SetLesson,
    Goal,
}

/// The rows of a surah's screen.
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
const GOAL_ROWS: [&str; 5] = ["Finish by", "Review a day", "Days a week", "Learning order", "Sleep screen"];
/// Months to the goal offered, in turn (0: no goal).
const GOAL_MONTHS: [i32; 9] = [0, 1, 2, 3, 4, 6, 9, 12, 18];
/// Review budgets offered, in ayat a day.
const BUDGETS: [u16; 7] = [15, 20, 30, 40, 60, 80, 120];

impl App {
    // ------------------------------------------------------------ helpers

    /// The page ayah `a` of surah `s` is on.
    fn ayah_page(idx: &PackIndex<'_>, s: u8, a: u16) -> Option<u16> {
        let rec = idx.surah(s as u16).ok()?;
        idx.ayah_idx(rec.first_ayah + a.saturating_sub(1)).ok().map(|x| x.page)
    }

    fn surah_name(idx: &PackIndex<'_>, s: u8) -> String {
        idx.surah(s as u16).map(|r| r.name).unwrap_or_else(|_| format!("Surah {s}"))
    }

    /// The session's key for the reading frame.
    pub(super) fn session_key(&self) -> Option<SessionKey> {
        self.session.as_ref().map(Session::key)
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
        // Inside a word's box (grown a little), else the nearest on the line.
        let hit = boxes.iter().find(|w| x >= w.x0 - slack && x <= w.x1 + slack && y >= w.top - slack && y <= w.bottom + slack).or_else(|| {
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
            SessionKind::Listen => match s.marks.len() {
                0 => format!("{name}: no slips"),
                1 => format!("{name}: 1 slip"),
                n => format!("{name}: {n} slips"),
            },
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
            Event::Tap { y, .. } | Event::DoubleTap { y, .. } if band(self, y) => self.finish_session(),
            Event::Menu | Event::Back | Event::Select => self.finish_session(),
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
                return self.finish_session();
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
    /// or (reading, or nothing shown yet) just go back to the surah.
    fn finish_session(&mut self) -> Action {
        let Some(s) = &self.session else { return Action::None };
        let surah = s.surah;
        match s.kind {
            SessionKind::Hidden | SessionKind::FirstWords if s.shown > 0 => {
                self.screen = Screen::HifzGrade { cursor: 0 };
                Action::Redraw { full: true }
            }
            SessionKind::Listen => {
                self.screen = Screen::HifzStamp { cursor: 0 };
                Action::Redraw { full: true }
            }
            _ => self.end_session(Screen::HifzItem { surah, cursor: 0 }),
        }
    }

    // ------------------------------------------------------------ screens: events

    /// Events on the Memorize screens; `None` for every other screen.
    pub(super) fn handle_hifz(&mut self, ev: Event, idx: &PackIndex<'_>) -> Option<Action> {
        let screen = self.screen.clone();
        Some(match screen {
            Screen::Hifz { cursor } => {
                let rows = self.home_rows();
                let picked = self.rows_event(ev, cursor, rows.len() as u8, |c| Screen::Hifz { cursor: c });
                match picked {
                    Picked::Row(r) => self.home_activate(idx, rows[r as usize]),
                    Picked::Back => self.back_to_menu(MenuId::Hifz),
                    Picked::Moved(a) => a,
                }
            }
            Screen::HifzMap => match ev {
                Event::Tap { x, y } => match self.map_tile_at(x, y) {
                    Some(s) => {
                        self.screen = Screen::HifzItem { surah: s, cursor: 0 };
                        Action::Redraw { full: true }
                    }
                    None => self.back_home(HomeRow::Map),
                },
                Event::Bookmark => Action::None,
                _ => self.back_home(HomeRow::Map),
            },
            Screen::HifzSurahs { cursor } => {
                let order: Vec<u8> = self.state.hifz.order().collect();
                let n = order.len() as u16;
                let a = self.handle_list(
                    ev,
                    cursor,
                    n,
                    |app, i| {
                        app.screen = Screen::HifzItem { surah: order[i as usize], cursor: 0 };
                        Action::Redraw { full: false }
                    },
                    |c| Screen::HifzSurahs { cursor: c },
                );
                if self.screen == Screen::Reading && a == (Action::Redraw { full: true }) {
                    // Back from the list goes to Memorize, not the page.
                    return Some(self.back_home(HomeRow::Surahs));
                }
                a
            }
            Screen::HifzItem { surah, cursor } => {
                let rows = self.item_rows(surah);
                match self.rows_event(ev, cursor, rows.len() as u8, |c| Screen::HifzItem { surah, cursor: c }) {
                    Picked::Row(r) => self.item_activate(idx, surah, rows[r as usize].0),
                    Picked::Back => self.back_home(HomeRow::Surahs),
                    Picked::Moved(a) => a,
                }
            }
            Screen::HifzLesson { surah, from, to, cursor } => self.handle_lesson(ev, surah, from, to, cursor),
            Screen::HifzGoal { cursor } => match self.rows_event(ev, cursor, GOAL_ROWS.len() as u8, |c| Screen::HifzGoal { cursor: c }) {
                Picked::Row(r) => self.goal_step(r, true),
                Picked::Back => self.back_home(HomeRow::Goal),
                Picked::Moved(a) => a,
            },
            Screen::HifzGrade { cursor } => match self.rows_event(ev, cursor, 4, |c| Screen::HifzGrade { cursor: c }) {
                Picked::Row(r) => self.grade(r),
                Picked::Back => self.grade(3),
                Picked::Moved(a) => a,
            },
            Screen::HifzStamp { cursor } => {
                let rows = self.stamp_rows();
                match self.rows_event(ev, cursor, rows.len() as u8, |c| Screen::HifzStamp { cursor: c }) {
                    Picked::Row(r) => self.stamp(rows[r as usize].0),
                    Picked::Back => self.stamp(StampRow::Discard),
                    Picked::Moved(a) => a,
                }
            }
            Screen::HifzCelebrate { .. } => match ev {
                Event::Bookmark => Action::None,
                _ => {
                    self.screen = Screen::Hifz { cursor: 0 };
                    Action::Redraw { full: true }
                }
            },
            _ => return None,
        })
    }

    /// Back to Memorize with the cursor on `row`.
    fn back_home(&mut self, row: HomeRow) -> Action {
        let cursor = self.home_rows().iter().position(|r| *r == row).unwrap_or(0) as u8;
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
            Event::Tap { y, .. } => {
                let row = self.row_at(y);
                if row == u16::MAX {
                    Picked::Back
                } else if row < n as u16 {
                    self.screen = mk(row as u8);
                    Picked::Row(row as u8)
                } else {
                    Picked::Moved(Action::None)
                }
            }
            Event::Select => Picked::Row(cursor),
            Event::Back | Event::Menu | Event::Swipe { .. } => Picked::Back,
            _ => Picked::Moved(Action::None),
        }
    }

    fn home_rows(&self) -> Vec<HomeRow> {
        let plan = self.state.hifz.plan(self.today());
        let mut rows = Vec::new();
        if plan.lesson.is_some() {
            rows.push(HomeRow::Lesson);
        }
        for s in plan.reviews().take(4 - rows.len()) {
            rows.push(HomeRow::Review(s));
        }
        if rows.is_empty() {
            rows.push(HomeRow::Done);
        }
        rows.extend([HomeRow::Map, HomeRow::Surahs, HomeRow::SetLesson, HomeRow::Goal]);
        rows
    }

    fn home_activate(&mut self, idx: &PackIndex<'_>, row: HomeRow) -> Action {
        let h = &self.state.hifz;
        match row {
            HomeRow::Lesson => match h.lesson {
                Some(l) => {
                    self.screen = Screen::HifzItem { surah: l.surah, cursor: 0 };
                    Action::Redraw { full: false }
                }
                None => Action::None,
            },
            HomeRow::Review(s) => self.start_session(idx, s, SessionKind::Hidden, 1, ayah_count(s)),
            HomeRow::Done | HomeRow::Map => {
                self.screen = Screen::HifzMap;
                Action::Redraw { full: true }
            }
            HomeRow::Surahs => {
                let at = h.next_new().and_then(|s| h.order().position(|x| x == s)).unwrap_or(0);
                self.screen = Screen::HifzSurahs { cursor: at as u16 };
                Action::Redraw { full: false }
            }
            HomeRow::SetLesson => {
                let (surah, from, to) = match h.lesson {
                    Some(l) => (l.surah, l.from, l.to),
                    None => {
                        let s = h.next_new().unwrap_or(h.last);
                        let e = h.entry(s);
                        let from = (e.learned + 1).min(ayah_count(s));
                        (s, from, (from + 2).min(ayah_count(s)))
                    }
                };
                self.screen = Screen::HifzLesson { surah, from, to, cursor: 0 };
                Action::Redraw { full: false }
            }
            HomeRow::Goal => {
                self.screen = Screen::HifzGoal { cursor: 0 };
                Action::Redraw { full: false }
            }
        }
    }

    fn item_rows(&self, s: u8) -> Vec<(ItemRow, &'static str)> {
        let h = &self.state.hifz;
        let stage = h.entry(s).stage;
        let mut rows = Vec::new();
        if h.lesson.map(|l| l.surah) == Some(s) {
            rows.push((ItemRow::ReadLesson, "Read the lesson"));
            rows.push((ItemRow::TestLesson, "Test yourself"));
            rows.push((ItemRow::KnowLesson, "I know the lesson"));
        }
        if stage.reviewed() {
            rows.push((ItemRow::Recite, "Recite from memory"));
            rows.push((ItemRow::FirstWords, "With first words"));
        }
        rows.push((ItemRow::Read, "Read it"));
        if stage.reviewed() {
            rows.push((ItemRow::Prayed, "I prayed with it today"));
        }
        rows.push((ItemRow::Listen, "Listen & stamp"));
        if !stage.reviewed() && h.lesson.map(|l| l.surah) != Some(s) {
            rows.push((ItemRow::StartLearning, "Start learning it"));
            rows.push((ItemRow::KnowIt, "I know it already"));
        }
        if stage != Stage::New {
            rows.push((ItemRow::Reset, "Start over"));
        }
        rows
    }

    fn item_activate(&mut self, idx: &PackIndex<'_>, s: u8, row: ItemRow) -> Action {
        let today = self.today();
        let n = ayah_count(s);
        let lesson = self.state.hifz.lesson.filter(|l| l.surah == s);
        match row {
            ItemRow::ReadLesson => match lesson {
                Some(l) => self.start_session(idx, s, SessionKind::Read, l.from, l.to),
                None => Action::None,
            },
            ItemRow::TestLesson => match lesson {
                Some(l) => self.start_session(idx, s, SessionKind::Hidden, l.from, l.to),
                None => Action::None,
            },
            ItemRow::KnowLesson => {
                self.state.hifz.lesson_learned(today);
                self.screen = Screen::Hifz { cursor: 0 };
                Action::Save
            }
            ItemRow::Recite => self.start_session(idx, s, SessionKind::Hidden, 1, n),
            ItemRow::FirstWords => self.start_session(idx, s, SessionKind::FirstWords, 1, n),
            ItemRow::Read => self.start_session(idx, s, SessionKind::Read, 1, n),
            ItemRow::Prayed => {
                self.state.hifz.prayed(s, today);
                self.screen = Screen::Hifz { cursor: 0 };
                Action::Save
            }
            ItemRow::Listen => self.start_session(idx, s, SessionKind::Listen, 1, n),
            ItemRow::StartLearning => {
                let from = (self.state.hifz.entry(s).learned + 1).min(n);
                self.screen = Screen::HifzLesson { surah: s, from, to: (from + 2).min(n), cursor: 0 };
                Action::Redraw { full: false }
            }
            ItemRow::KnowIt => {
                self.state.hifz.mark_ready(s, today);
                self.screen = Screen::HifzItem { surah: s, cursor: 0 };
                Action::Save
            }
            ItemRow::Reset => {
                self.screen = Screen::Confirm {
                    title: format!("Start {} over?", Self::surah_name(idx, s)),
                    lines: alloc::vec![String::from("Its record goes: memorized or not, reviews, and the words to watch.")],
                    action: Confirm::HifzReset(s),
                    back: alloc::boxed::Box::new(Screen::HifzItem { surah: s, cursor: 0 }),
                };
                Action::Redraw { full: false }
            }
        }
    }

    /// The confirmed "Start over".
    pub(super) fn confirm_hifz_reset(&mut self, s: u8) -> Action {
        self.state.hifz.reset(s);
        self.screen = Screen::HifzItem { surah: s, cursor: 0 };
        Action::Save
    }

    fn handle_lesson(&mut self, ev: Event, surah: u8, from: u16, to: u16, cursor: u8) -> Action {
        const N: u8 = 5;
        let mk = |surah, from, to, cursor| Screen::HifzLesson { surah, from, to, cursor };
        // Steps: rows 0-2 change a value (Next/Prev, or a tap on the row's
        // left half for less, right half for more).
        let step = |app: &mut App, row: u8, more: bool| -> Action {
            let order: Vec<u8> = app.state.hifz.order().collect();
            let (mut s, mut f, mut t) = (surah, from, to);
            match row {
                0 => {
                    let i = order.iter().position(|&x| x == s).unwrap_or(0);
                    let len = order.len();
                    s = order[if more { (i + 1) % len } else { (i + len - 1) % len }];
                    let learned = app.state.hifz.entry(s).learned;
                    f = (learned + 1).min(ayah_count(s));
                    t = (f + 2).min(ayah_count(s));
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
            Event::Tap { x, y } => {
                let row = self.row_at(y);
                if row == u16::MAX {
                    return self.back_home(HomeRow::SetLesson);
                }
                if row < 3 {
                    let mid = self.ui_cfg().width as u16 / 2;
                    return step(self, row as u8, x >= mid);
                }
                match row {
                    3 => self.lesson_pick(true, surah, from, to),
                    4 => self.lesson_pick(false, surah, from, to),
                    _ => Action::None,
                }
            }
            Event::Select => match cursor {
                3 => self.lesson_pick(true, surah, from, to),
                4 => self.lesson_pick(false, surah, from, to),
                r => step(self, r, true),
            },
            Event::Back | Event::Menu | Event::Swipe { .. } => self.back_home(HomeRow::SetLesson),
            _ => Action::None,
        }
    }

    /// Set the lesson (`set`) or clear it, then back to Memorize.
    fn lesson_pick(&mut self, set: bool, surah: u8, from: u16, to: u16) -> Action {
        if set {
            let today = self.today();
            self.state.hifz.set_lesson(surah, from, to, today);
        } else {
            self.state.hifz.lesson = None;
        }
        self.screen = Screen::Hifz { cursor: 0 };
        Action::Save
    }

    /// Move goal row `r` on to its next value.
    fn goal_step(&mut self, r: u8, more: bool) -> Action {
        let today = self.today();
        let h = &mut self.state.hifz;
        match r {
            0 => {
                let Some(t) = today else {
                    self.screen = Screen::Notice {
                        title: String::from("Set the clock first"),
                        lines: alloc::vec![String::from("A goal needs the date: join Wi-Fi in Wi-Fi & updates and the clock sets itself.")],
                        back: alloc::boxed::Box::new(Screen::HifzGoal { cursor: 0 }),
                    };
                    return Action::Redraw { full: false };
                };
                let months = h.goal.map_or(0, |(a, b)| libm::roundf((b - a) as f32 / 30.44) as i32);
                let i = GOAL_MONTHS.iter().position(|&m| m == months).unwrap_or(0);
                let next = GOAL_MONTHS[(i + 1) % GOAL_MONTHS.len()];
                h.goal = (next > 0).then(|| (t, t + (next as f32 * 30.44) as i32));
            }
            1 => {
                let i = BUDGETS.iter().position(|&b| b >= h.budget).unwrap_or(0);
                h.budget = BUDGETS[if more { (i + 1) % BUDGETS.len() } else { (i + BUDGETS.len() - 1) % BUDGETS.len() }];
            }
            2 => h.week_target = if more { h.week_target % 7 + 1 } else { (h.week_target + 5) % 7 + 1 },
            3 => h.downward = !h.downward,
            4 => self.state.settings.sleep_screen = self.next_sleep_screen(),
            _ => return Action::None,
        }
        self.screen = Screen::HifzGoal { cursor: r };
        Action::Save
    }

    /// Grade row `r` of the grade screen (3: don't count it).
    fn grade(&mut self, r: u8) -> Action {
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
        let h = &mut self.state.hifz;
        let lesson = h.lesson.filter(|l| l.surah == s.surah && l.from == s.from && l.to == s.to);
        match (grade, lesson) {
            (Some(Grade::Good), Some(_)) => h.lesson_learned(today),
            // A lesson not yet sure stays the lesson; the day counts.
            (Some(_), Some(_)) => h.worked(today),
            (Some(g), None) if s.whole() => h.review(s.surah, g, today),
            (Some(_), None) => h.worked(today),
            (None, _) => {}
        }
        self.end_session(Screen::Hifz { cursor: 0 })
    }

    fn stamp_rows(&self) -> Vec<(StampRow, String)> {
        let Some(s) = &self.session else { return alloc::vec![(StampRow::Discard, String::from("Back"))] };
        let stage = self.state.hifz.entry(s.surah).stage;
        let slips = slips(s.marks.len());
        let mut rows = Vec::new();
        if s.whole() && stage != Stage::Memorized {
            rows.push((StampRow::Stamp, String::from("Memorized: stamp it")));
            rows.push((StampRow::NotYet, format!("Not yet ({slips})")));
        } else {
            rows.push((StampRow::NotYet, format!("Save: {slips}")));
        }
        rows.push((StampRow::Discard, String::from("Don't count it")));
        rows
    }

    fn stamp(&mut self, row: StampRow) -> Action {
        let Some(s) = self.session.clone() else {
            self.screen = Screen::Hifz { cursor: 0 };
            return Action::Redraw { full: true };
        };
        let today = self.today();
        match row {
            StampRow::Stamp => {
                self.state.hifz.listened(s.surah, &s.marks, true, today);
                self.end_session(Screen::HifzCelebrate { surah: s.surah })
            }
            StampRow::NotYet => {
                self.state.hifz.listened(s.surah, &s.marks, false, today);
                self.end_session(Screen::HifzItem { surah: s.surah, cursor: 0 })
            }
            StampRow::Discard => self.end_session(Screen::HifzItem { surah: s.surah, cursor: 0 }),
        }
    }

    // ------------------------------------------------------------ screens: drawing

    /// Draw the Memorize screens; false for any other screen.
    pub(super) fn render_hifz(&self, idx: &PackIndex<'_>, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) -> bool {
        match &self.screen {
            Screen::Hifz { cursor } => self.render_home(idx, *cursor, fonts, canvas, cache),
            Screen::HifzMap => self.render_map(idx, fonts, canvas, cache),
            Screen::HifzSurahs { cursor } => self.render_surahs(idx, *cursor, fonts, canvas, cache),
            Screen::HifzItem { surah, cursor } => self.render_item(idx, *surah, *cursor, fonts, canvas, cache),
            Screen::HifzLesson { surah, from, to, cursor } => self.render_lesson(idx, *surah, *from, *to, *cursor, fonts, canvas, cache),
            Screen::HifzGoal { cursor } => self.render_goal(*cursor, fonts, canvas, cache),
            Screen::HifzGrade { cursor } => self.render_grade(idx, *cursor, fonts, canvas, cache),
            Screen::HifzStamp { cursor } => self.render_stamp(idx, *cursor, fonts, canvas, cache),
            Screen::HifzCelebrate { surah } => self.render_celebrate(idx, *surah, fonts, canvas, cache),
            _ => return false,
        }
        true
    }

    fn render_home(&self, idx: &PackIndex<'_>, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let rows = self.home_rows();
        let h = &self.state.hifz;
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Memorize");
        for (i, row) in rows.iter().enumerate() {
            let r = i as u16;
            ui.preference_outline(r, i as u8 == cursor);
            match *row {
                HomeRow::Lesson => {
                    let v = h.lesson.map(|l| format!("{}, {}", Self::surah_name(idx, l.surah), ayah_range(l.from, l.to))).unwrap_or_default();
                    ui.preference_row(r, "New lesson", &v);
                }
                HomeRow::Review(s) => {
                    let label = if h.entry(s).level <= crate::hifz::RECENT_LEVEL { "Review (recent)" } else { "Review" };
                    ui.preference_row(r, label, &format!("{}, {}", Self::surah_name(idx, s), ayat(ayah_count(s))));
                }
                HomeRow::Done => {
                    let v = if self.today().is_some() { "All done for today. Masha'Allah!" } else { "Set the clock to plan the days" };
                    ui.preference_row(r, "Today", v);
                }
                HomeRow::Map => {
                    let (n, _) = h.memorized();
                    ui.preference_row(r, "My mountain", &format!("{n} of {} surahs memorized", h.surah_count()));
                }
                HomeRow::Surahs => ui.preference_row(r, "My surahs", "practise, listen, stamp"),
                HomeRow::SetLesson => {
                    let v = match h.lesson {
                        Some(_) => String::from("change or clear it"),
                        None => match h.next_new() {
                            Some(s) => format!("next: {}", Self::surah_name(idx, s)),
                            None => String::from("the whole set is learned"),
                        },
                    };
                    ui.preference_row(r, "Lesson from class", &v);
                }
                HomeRow::Goal => {
                    let v = match (h.goal, self.today()) {
                        (Some((_, end)), Some(t)) => format!("finish by {}", short_date(end, t)),
                        _ => String::from("not set"),
                    };
                    ui.preference_row(r, "Goal & pace", &v);
                }
            }
        }
        let n = rows.len() as u16;
        let mut notes: Vec<String> = Vec::new();
        if let Some(t) = self.today() {
            let days = h.week(t).iter().filter(|&&d| d).count();
            notes.push(format!("This week: {days} of {} days.", h.week_target));
        }
        if let Some((r, left)) = h.next_reward() {
            notes.push(format!("{} more {} to: {}", left, if left == 1 { "surah" } else { "surahs" }, r.text));
        }
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(n, &refs);
        // Week marks beside the first note.
        if let Some(t) = self.today() {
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

    fn render_surahs(&self, idx: &PackIndex<'_>, cursor: u16, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let order: Vec<u8> = h.order().collect();
        let today = self.today();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("My surahs");
        let rows = self.rows();
        let n = order.len() as u16;
        let first = cursor - cursor % rows;
        for r in 0..rows {
            let i = first + r;
            if i >= n {
                break;
            }
            let s = order[i as usize];
            let e = h.entry(s);
            ui.row(r, i == cursor);
            let status = stage_text(&e, today, h.lesson.map(|l| l.surah) == Some(s));
            ui.hifz_surah_row(r, idx, s, &format!("{s}. {}", Self::surah_name(idx, s)), &status, e.shade(today));
        }
        ui.footer(first, n);
    }

    fn render_item(&self, idx: &PackIndex<'_>, s: u8, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let e = h.entry(s);
        let today = self.today();
        let rows = self.item_rows(s);
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title(&format!("{s}. {}", Self::surah_name(idx, s)));
        for (i, (_, label)) in rows.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.menu_row(i as u16, label, false);
        }
        let mut notes: Vec<String> = Vec::new();
        notes.push(format!("{} ({}).", capitalized(&stage_text(&e, today, h.lesson.map(|l| l.surah) == Some(s))), ayat(ayah_count(s))));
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

    #[allow(clippy::too_many_arguments)]
    fn render_lesson(&self, idx: &PackIndex<'_>, s: u8, from: u16, to: u16, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Lesson from class");
        let values = [format!("< {} >", Self::surah_name(idx, s)), format!("< {from} >"), format!("< {to} >")];
        for (i, (label, v)) in ["Surah", "From ayah", "To ayah"].iter().zip(values.iter()).enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.label_row(i as u16, label, Some(v.as_str()));
        }
        ui.preference_outline(3, cursor == 3);
        ui.menu_row(3, "Set this lesson", false);
        ui.preference_outline(4, cursor == 4);
        ui.menu_row(4, "No lesson", false);
        let first = format!("{} has {}; this lesson is {}.", Self::surah_name(idx, s), ayat(ayah_count(s)), ayat(to - from + 1));
        ui.notes(5, &[first.as_str(), "Tap the left of a row for less, the right for more. The lesson comes first on Memorize until it is learned."]);
    }

    fn render_goal(&self, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let h = &self.state.hifz;
        let today = self.today();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Goal & pace");
        let (a, b) = (h.first, h.last);
        let order = if h.downward { format!("from surah {b} back") } else { format!("from surah {a} on") };
        let finish = match (h.goal, today) {
            (Some((_, end)), Some(t)) => short_date(end, t),
            _ => String::from("no goal"),
        };
        let values = [finish, ayat(h.budget), format!("{}", h.week_target), order, String::from(self.sleep_screen_label())];
        for (i, label) in GOAL_ROWS.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.preference_row(i as u16, label, values[i].as_str());
        }
        let mut notes: Vec<String> = Vec::new();
        if let Some(t) = today {
            if let Some(g) = h.goal_status(t) {
                notes.push(format!("{} of {} ayat memorized.", g.done, g.total));
                if g.days_left > 0 {
                    notes.push(format!("To finish on time: about {} ayat a week.", libm::ceilf(g.per_week) as u32));
                    let ahead = g.ahead();
                    notes.push(match ahead {
                        0 => String::from("Right on pace."),
                        n if n > 0 => format!("{} ahead of the pace. Keep it up!", ayat(n as u16)),
                        n => format!("{} behind the pace: a little more each day catches up.", ayat((-n) as u16)),
                    });
                }
            }
        }
        notes.push(String::from("Tap a row to change it."));
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(GOAL_ROWS.len() as u16, &refs);
    }

    fn render_grade(&self, idx: &PackIndex<'_>, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let name = self.session.as_ref().map(|s| Self::surah_name(idx, s.surah)).unwrap_or_default();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title(&format!("How did {name} go?"));
        for (i, label) in ["No mistakes", "A slip or two", "I needed help", "Don't count it"].iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.menu_row(i as u16, label, false);
        }
        ui.notes(4, &["Be honest: a surah that needed help comes back sooner, which is how it sticks."]);
    }

    fn render_stamp(&self, idx: &PackIndex<'_>, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let rows = self.stamp_rows();
        let s = self.session.clone();
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title(&s.as_ref().map(|s| Self::surah_name(idx, s.surah)).unwrap_or_default());
        for (i, (_, label)) in rows.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.menu_row(i as u16, label, false);
        }
        let mut notes: Vec<String> = Vec::new();
        if let Some(s) = &s {
            if s.marks.is_empty() {
                notes.push(String::from("No slips caught."));
            } else {
                let mut m = s.marks.clone();
                m.sort();
                let list: Vec<String> = m.iter().take(10).map(|w| format!("{}:{}", w.ayah, w.word)).collect();
                notes.push(format!("Slips (ayah:word): {}.", list.join(", ")));
            }
            notes.push(String::from("The words caught are kept as words to watch and come up in practice."));
        }
        let refs: Vec<&str> = notes.iter().map(String::as_str).collect();
        ui.notes(rows.len() as u16, &refs);
    }

    /// The mountain's stones: (surah, x, y, w, h), the first in learning
    /// order at the bottom right, climbing in rows that turn at each end.
    fn map_tiles(&self) -> Vec<(u8, i32, i32, i32, i32)> {
        let c = self.ui_cfg();
        let order: Vec<u8> = self.state.hifz.order().collect();
        let n = order.len().max(1) as i32;
        let cols = if c.width > c.height { 8 } else { 5 };
        let rows = (n + cols - 1) / cols;
        let (left, right) = (c.margin_left as i32 + 8, (c.width - c.margin_right) as i32 - 8);
        let top = c.margin_top as i32 + (c.height as i32 / 8);
        let bottom = (c.height - c.margin_bottom) as i32 - (c.height as i32 / 14);
        let cw = (right - left) / cols;
        let rh = (bottom - top) / rows.max(1);
        let gap = (cw / 10).max(4);
        let mut out = Vec::new();
        for (i, &s) in order.iter().enumerate() {
            let i = i as i32;
            let row = i / cols;
            let k = i % cols;
            // Rows run right to left, then left to right, as a path does.
            let col = if row % 2 == 0 { cols - 1 - k } else { k };
            let x = left + col * cw + gap / 2;
            let y = bottom - (row + 1) * rh + gap / 2;
            out.push((s, x, y, cw - gap, rh - gap));
        }
        out
    }

    fn map_tile_at(&self, x: u16, y: u16) -> Option<u8> {
        let (x, y) = (x as i32, y as i32);
        self.map_tiles().into_iter().find(|&(_, tx, ty, tw, th)| x >= tx && x < tx + tw && y >= ty && y < ty + th).map(|t| t.0)
    }

    fn render_map(&self, idx: &PackIndex<'_>, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let c = self.ui_cfg();
        let h = &self.state.hifz;
        let today = self.today();
        let tiles = self.map_tiles();
        let (cx, w) = (c.width as i32 / 2, c.width as i32);
        let top = c.margin_top as i32 + 10;
        let big = (w / 16).clamp(18, 44) as f32;
        let small = (big * 0.55).max(12.0);
        centred(canvas, "Recite and rise", cx, top as f32, big, 255);
        let (n, ayat_done) = h.memorized();
        centred(canvas, &format!("{n} of {} surahs, {ayat_done} ayat", h.surah_count()), cx, top as f32 + big * 1.35, small, 200);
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
        let next = h.next_new();
        for &(s, x, y, tw, th) in &tiles {
            let e = h.entry(s);
            let r = (tw.min(th) / 6).max(4);
            canvas.fill_rect(x, y, tw, th, 0);
            let band_h = th * 3 / 10;
            match (e.stage, e.shade(today)) {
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
                    let thick = if e.stage == Stage::Memorized { 3 } else { 2 };
                    canvas.stroke_rounded_rect(x, y, tw, th, r, thick, 255);
                    if e.stage == Stage::Ready {
                        // Waiting for a listener: a hollow star.
                        crate::vector::star8((x + tw - r - 6) as f32, (y + r + 6) as f32, (r as f32).clamp(5.0, 9.0), 0.0).fill(canvas, 170, crate::vector::Mode::Over);
                    }
                }
                (Stage::Learning, _) => {
                    let part = e.learned as i32 * (tw - 4) / ayah_count(s).max(1) as i32;
                    canvas.stroke_rect(x + 2, y + th - band_h, tw - 4, band_h - 2, 1, 170);
                    canvas.fill_rect(x + 2, y + th - band_h, part, band_h - 2, 170);
                    canvas.stroke_rounded_rect(x, y, tw, th, r, 2, 200);
                }
                _ => canvas.stroke_rounded_rect(x, y, tw, th, r, 1, 110),
            }
            // The name in the upper part, the number under it, both above
            // the band.
            let name_ink = if e.stage == Stage::New { 110 } else { 255 };
            let area_h = th - band_h - 4;
            let ns = (area_h as f32 * 0.24).clamp(10.0, 26.0);
            let name_h = area_h - ns as i32 - 8;
            draw_surah_glyph(idx, fonts, canvas, cache, s, x + tw / 2, y + 4 + name_h / 2, tw - 12, name_h * 8 / 10, name_ink);
            centred(canvas, &format!("{s}"), x + tw / 2, (y + 4 + name_h) as f32, ns, name_ink);
            if Some(s) == next {
                // You are here.
                canvas.stroke_rounded_rect(x - 4, y - 4, tw + 8, th + 8, r + 3, 2, 255);
            }
        }
        let foot = (c.height - c.margin_bottom) as f32 - small * 1.6;
        centred(canvas, "Tap a surah. Reviews keep the stones dark.", cx, foot, small, 160);
    }

    /// Memorize as the sleep screen, onto `canvas` (cleared first,
    /// portrait, the screen's size): today's plan, a small mountain, the
    /// week and the next reward. Only the built-in UI type: nothing to load.
    pub(super) fn draw_sleep_hifz(&self, idx: &PackIndex<'_>, canvas: &mut Canvas) {
        canvas.clear();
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
        let plan = h.plan(today);
        let mut lines: Vec<String> = Vec::new();
        if let Some(l) = plan.lesson {
            lines.push(format!("New lesson: {}, {}", Self::surah_name(idx, l.surah), ayah_range(l.from, l.to)));
        }
        let reviews: Vec<String> = plan.reviews().map(|r| Self::surah_name(idx, r)).collect();
        if !reviews.is_empty() {
            lines.push(format!("Review: {}", reviews.join(", ")));
        }
        if lines.is_empty() {
            lines.push(String::from(if today.is_some() { "All done for today. Masha'Allah!" } else { "Set the clock to plan the days." }));
        }
        let size = px(19.0);
        for line in &lines {
            for part in wrap(line, size, room) {
                uifont::draw_text_px(canvas, &part, left, y, size, 255);
                y += size * 1.45;
            }
            y += size * 0.35;
        }
        // The mountain, small: numbers in the stones.
        let order: Vec<u8> = h.order().collect();
        let cols = 8i32;
        let rows = (order.len() as i32 + cols - 1) / cols;
        let gap = px(5.0).max(2.0) as i32;
        let tw = ((room as i32) - gap * (cols - 1)) / cols;
        let th = (tw as f32 * 0.78) as i32;
        let bottom_room = px(150.0) as i32;
        let grid_h = rows * th + (rows - 1) * gap;
        // Centred between the plan and the lines under it.
        let free_top = y as i32 + px(10.0) as i32;
        let free_bottom = y0 + vh - m - bottom_room;
        let gy = (free_top + (free_bottom - free_top - grid_h).max(0) / 2).min(free_bottom - grid_h);
        let next = h.next_new();
        let ns = (th as f32 * 0.42).clamp(9.0, 30.0);
        for (i, &su) in order.iter().enumerate() {
            let i = i as i32;
            let (row, k) = (i / cols, i % cols);
            let col = if row % 2 == 0 { cols - 1 - k } else { k };
            let x = left as i32 + col * (tw + gap);
            let ty = gy + (rows - 1 - row) * (th + gap);
            let e = h.entry(su);
            let r = (th / 5).max(2);
            let (fill, text) = match (e.stage, e.shade(today)) {
                (Stage::Memorized | Stage::Ready, Some(Shade::Fresh)) => (255, 0),
                (Stage::Memorized | Stage::Ready, Some(Shade::Good)) => (170, 0),
                // Light gray dithers on the X4's four tones: an outline.
                (Stage::Memorized | Stage::Ready, Some(Shade::Due)) => (0, 255),
                (Stage::Memorized | Stage::Ready, _) => (0, 255),
                (Stage::Learning, _) => (0, 255),
                _ => (0, 110),
            };
            if fill > 0 {
                crate::vector::Path::rect(x as f32, ty as f32, tw as f32, th as f32).fill(canvas, fill, crate::vector::Mode::Over);
            }
            let outline = match (e.stage, e.shade(today)) {
                (Stage::New, _) => (1, 110),
                (Stage::Learning, _) => (2, 200),
                (_, Some(Shade::Due)) => ((th / 9).max(3), 255),
                _ => (2, 255),
            };
            canvas.stroke_rounded_rect(x, ty, tw, th, r, outline.0, outline.1);
            if e.stage == Stage::Learning {
                let part = e.learned as i32 * (tw - 4) / ayah_count(su).max(1) as i32;
                canvas.fill_rect(x + 2, ty + th - th / 5 - 1, part, th / 5, 170);
            }
            centred(canvas, &format!("{su}"), x + tw / 2, ty as f32 + (th as f32 - ns) / 2.0 - 1.0, ns, text);
            if Some(su) == next {
                canvas.stroke_rounded_rect(x - 3, ty - 3, tw + 6, th + 6, r + 2, 2, 255);
            }
        }
        // The week, the count, the next reward.
        let mut y = (gy + grid_h) as f32 + px(26.0);
        let (n, ayat_done) = h.memorized();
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
        uifont::draw_text_px(canvas, &format!("{n} of {} surahs memorized, {ayat_done} ayat", h.surah_count()), left, y, px(17.0), 255);
        y += px(30.0);
        if let Some((r, left_n)) = h.next_reward() {
            let text = format!("{} more {} to: {}", left_n, if left_n == 1 { "surah" } else { "surahs" }, r.text);
            for part in wrap(&text, px(17.0), room) {
                uifont::draw_text_px(canvas, &part, left, y, px(17.0), 200);
                y += px(25.0);
            }
        }
    }

    fn render_celebrate(&self, idx: &PackIndex<'_>, s: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let c = self.ui_cfg();
        let h = &self.state.hifz;
        let (cx, w, hh) = (c.width as i32 / 2, c.width as i32, c.height as i32);
        let big = (w / 11).clamp(24, 72) as f32;
        let mid = (w / 22).clamp(14, 36) as f32;
        let small = (mid * 0.7).max(12.0);
        // A frame of stars.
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
        draw_surah_glyph(idx, fonts, canvas, cache, s, cx, y as i32 + gh / 2, w * 2 / 3, gh, 255);
        y += gh as f32 + mid * 0.8;
        centred(canvas, &format!("Surah {} ({})", Self::surah_name(idx, s), ayat(ayah_count(s))), cx, y, mid, 255);
        y += mid * 2.0;
        if let Some(t) = self.today() {
            centred(canvas, &long_date(t), cx, y, small, 200);
            y += small * 1.8;
        }
        let (n, _) = h.memorized();
        centred(canvas, &format!("{n} of {} surahs", h.surah_count()), cx, y, mid, 255);
        y += mid * 1.8;
        if let Some(r) = h.last_reward().filter(|r| r.at == n) {
            centred(canvas, &format!("Reward earned: {}", r.text), cx, y, mid, 255);
            y += mid * 1.6;
        } else if let Some((r, left)) = h.next_reward() {
            centred(canvas, &format!("{} more to: {}", left, r.text), cx, y, small, 200);
            y += small * 1.6;
        }
        for i in 0..5 {
            let sx = cx + (i - 2) * (big as i32);
            crate::vector::star8(sx as f32, y + big * 0.6, big * 0.28, 0.0).fill(canvas, if i == 2 { 255 } else { 170 }, crate::vector::Mode::Over);
        }
        centred(canvas, "Tap to go on", cx, (hh - c.margin_bottom as i32) as f32 - small * 3.0, small, 160);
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

impl Ui<'_> {
    /// A surah of the set: its calligraphic name on the right, number and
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
            Some(Shade::Due) => self.canvas.fill_rect(sx, sy, sw, sw, 70),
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

fn ayat(n: u16) -> String {
    if n == 1 { String::from("1 ayah") } else { format!("{n} ayat") }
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

fn slips(n: usize) -> String {
    match n {
        0 => String::from("no slips"),
        1 => String::from("1 slip"),
        n => format!("{n} slips"),
    }
}

/// Where a surah stands, in a few words.
fn stage_text(e: &crate::hifz::Entry, today: Option<crate::hifz::Day>, lesson: bool) -> String {
    match e.stage {
        Stage::New if lesson => String::from("the lesson"),
        Stage::New => String::from("not started"),
        Stage::Learning => format!("learning: {} of {}", e.learned, ayah_count(e.surah)),
        Stage::Ready => String::from("ready to be heard"),
        Stage::Memorized => match (e.shade(today), today, e.last) {
            (Some(Shade::Due | Shade::Faded), _, _) => String::from("memorized, needs review"),
            (_, Some(t), Some(l)) if t == l => String::from("memorized, reviewed today"),
            _ => String::from("memorized"),
        },
    }
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    let mut out = String::new();
    if let Some(f) = c.next() {
        out.push(f.to_ascii_uppercase());
        out.push_str(c.as_str());
    }
    out
}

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

    fn first_ayah(s: u8) -> u16 {
        SURAH_AYAHS[..(s - 1) as usize].iter().sum()
    }

    /// Every surah's record, and Al-Fil's ayat: 1-3 on page 601, 4-5 on 602.
    fn pack() -> quran_pack::PackBytes {
        let surahs = (1..=114u16)
            .map(|id| SurahRec { id, first_page: 600, last_page: 0, first_ayah: first_ayah(id as u8), ayah_count: SURAH_AYAHS[id as usize - 1], name_glyph: 0, bismillah_pre: false, name: format!("S{id}") })
            .collect();
        let ayahs = (1..=5u16).map(|a| (first_ayah(105) + a - 1, AyahModel { surah: 105, ayah: a, page: if a <= 3 { 601 } else { 602 }, glyphs: Vec::new() })).collect();
        PackModel { surahs, ayahs, ..Default::default() }.serialize()
    }

    const DAY: i32 = 20_400;

    /// On page 50, the clock set, Al-Fil practised to the end yesterday.
    fn app() -> App {
        let mut a = App::new(Persisted { page: 50, ..Default::default() });
        a.caps.clock = true;
        a.now = Some(DAY as i64 * 86_400 + 43_200);
        a.state.hifz.mark_ready(105, Some(DAY - 1));
        a
    }

    #[test]
    fn reciting_from_memory_shows_ayah_by_ayah_and_grades_it() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app();
        // Due today: it is on the plan, and opens from Memorize.
        assert!(a.home_rows().contains(&HomeRow::Review(105)));
        a.screen = Screen::HifzItem { surah: 105, cursor: 0 };
        assert_eq!(a.item_rows(105)[0].0, ItemRow::Recite);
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
        assert_eq!(a.screen, Screen::HifzGrade { cursor: 0 });
        assert_eq!(a.handle(Event::Select, &idx), Action::Save);
        let e = a.state.hifz.entry(105);
        assert_eq!((e.level, e.last), (1, Some(DAY)));
        assert!(a.session.is_none());
        assert_eq!((a.screen.clone(), a.page()), (Screen::Hifz { cursor: 0 }, 50));
        assert!(!a.home_rows().contains(&HomeRow::Review(105)));
    }

    #[test]
    fn stopping_before_anything_shown_counts_nothing() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app();
        a.screen = Screen::HifzItem { surah: 105, cursor: 0 };
        a.handle(Event::Select, &idx);
        // The band at the top ends it.
        a.handle(Event::Tap { x: 240, y: 4 }, &idx);
        assert_eq!((a.screen.clone(), a.page()), (Screen::HifzItem { surah: 105, cursor: 0 }, 50));
        assert_eq!(a.state.hifz.entry(105).level, 0);
    }

    #[test]
    fn a_listener_marks_words_and_stamps_the_surah() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app();
        let listen = a.item_rows(105).iter().position(|r| r.0 == ItemRow::Listen).unwrap() as u8;
        a.screen = Screen::HifzItem { surah: 105, cursor: listen };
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
        assert_eq!(a.stamp_rows()[0].0, StampRow::Stamp);
        a.handle(Event::Select, &idx);
        assert_eq!((a.screen.clone(), a.page()), (Screen::HifzCelebrate { surah: 105 }, 50));
        let e = a.state.hifz.entry(105);
        assert_eq!((e.stage, e.stamped), (Stage::Memorized, Some(DAY)));
        assert_eq!(e.weak, vec![WordRef { ayah: 2, word: 2 }]);
        // Any input goes on to Memorize.
        a.handle(Event::Tap { x: 10, y: 10 }, &idx);
        assert_eq!(a.screen, Screen::Hifz { cursor: 0 });
    }

    #[test]
    fn the_lesson_is_set_from_its_screen() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app();
        a.screen = Screen::HifzLesson { surah: 104, from: 1, to: 3, cursor: 2 };
        // To ayah: one more, then set.
        a.handle(Event::Next, &idx);
        assert_eq!(a.screen, Screen::HifzLesson { surah: 104, from: 1, to: 4, cursor: 2 });
        a.screen = Screen::HifzLesson { surah: 104, from: 1, to: 4, cursor: 3 };
        a.handle(Event::Select, &idx);
        assert_eq!(a.state.hifz.lesson.map(|l| (l.surah, l.from, l.to)), Some((104, 1, 4)));
        assert_eq!(a.home_rows()[0], HomeRow::Lesson);
        // Learned from a clean test: it becomes the surah's progress.
        a.screen = Screen::HifzItem { surah: 104, cursor: 1 };
        assert_eq!(a.item_rows(104)[1].0, ItemRow::TestLesson);
    }

    #[test]
    fn memorize_is_on_the_menu() {
        let bytes = pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut a = app();
        a.screen = Screen::Menu { cursor: 0 };
        let row = a.menu().iter().position(|(id, _)| *id == MenuId::Hifz).unwrap() as u8;
        a.screen = Screen::Menu { cursor: row };
        a.handle(Event::Select, &idx);
        assert_eq!(a.screen, Screen::Hifz { cursor: 0 });
        a.handle(Event::Back, &idx);
        assert_eq!(a.screen, Screen::Menu { cursor: row });
    }
}
