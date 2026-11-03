//! Reading progress in the app: counting pages as they are read, the
//! Reading progress screen (show the progress, carry the khatam on from
//! this page or begin a new one, choose it for the sleep screen) and the
//! progress full screen, in the app or as the sleep screen.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use quran_pack::PackIndex;

use super::screens::Confirm;
use super::{surah_of_page, Action, App, Event, MenuId, Screen, SleepScreen, Ui};
use crate::cache::GlyphCache;
use crate::canvas::Canvas;
use crate::clock::{self, Insets};
use crate::fonts::FontSource;
use crate::progress::face::{self, Facts};
use crate::progress::{Day, Read, JUZ_FIRSTS};

/// Seconds a page must be on screen for a turn on from it to count it as
/// read; a turn sooner is a flip past it (looking for a place, a page
/// turned twice by mistake). Reading a Mushaf page takes a minute or more.
pub const MIN_READ_S: i64 = 20;

/// Rows of the Reading progress screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ProgressRow {
    Show,
    Here,
    New,
    Sleep,
}

impl App {
    /// Today where the reader is (days since 1970-01-01, local time), when
    /// the clock is set.
    pub fn today(&self) -> Option<Day> {
        let now = self.now?;
        let (offset, _) = self.tz().offset_at(now);
        Some(crate::time::days_of(now + offset as i64) as Day)
    }

    /// The reader turns on from the page on screen: count it as read,
    /// unless it was only flipped past (up for less than [`MIN_READ_S`],
    /// when the clock can tell) or is counted already. A khatam completed
    /// shows the progress full screen. True when the page counted.
    pub(super) fn note_read(&mut self) -> bool {
        if self.counted {
            return false;
        }
        if let (Some(at), Some(now)) = (self.arrived, self.now) {
            if (0..MIN_READ_S).contains(&(now - at)) {
                return false;
            }
        }
        self.counted = true;
        let today = self.today();
        if self.state.progress.read(self.state.page, today) == Read::Completed {
            self.screen = Screen::ProgressView { celebrate: true };
        }
        true
    }

    /// A turn on from the last page: nowhere to go, but the page is read.
    pub(super) fn read_last_page(&mut self) -> Action {
        if self.note_read() { Action::Save } else { Action::None }
    }

    /// True when sleeping should show the progress: chosen, and the type
    /// it is drawn with is built in. It needs no clock (without one it
    /// shows the khatam and the totals).
    pub fn sleep_progress(&self) -> bool {
        self.state.settings.sleep_screen == SleepScreen::Progress && clock::assets::embedded().is_some()
    }

    /// The sleep screen after the current one, for the rows that cycle
    /// them: hadith, the clock (with an RTC), reading progress.
    pub(super) fn next_sleep_screen(&self) -> SleepScreen {
        match self.state.settings.sleep_screen {
            SleepScreen::Hadith if self.caps.clock => SleepScreen::Clock,
            SleepScreen::Hadith | SleepScreen::Clock => SleepScreen::Progress,
            SleepScreen::Progress => SleepScreen::Hadith,
        }
    }

    pub(super) fn sleep_screen_label(&self) -> &'static str {
        match self.state.settings.sleep_screen {
            SleepScreen::Hadith => "hadith",
            SleepScreen::Clock => "clock",
            SleepScreen::Progress => "reading progress",
        }
    }

    /// What the progress screen shows today.
    fn progress_facts(&self, idx: &PackIndex<'_>, celebrate: bool) -> Facts {
        let mut juz = JUZ_FIRSTS;
        for (j, first) in juz.iter_mut().enumerate() {
            if let Ok(r) = idx.juz(j as u16 + 1) {
                if r.first_page != 0 {
                    *first = r.first_page;
                }
            }
        }
        let p = &self.state.progress;
        let surah = p.khatam.and_then(|k| idx.surah(surah_of_page(idx, k.next)).ok()).map(|s| s.name);
        Facts { summary: p.summary(self.today()), juz, surah, hijri_adjust: self.state.settings.hijri_adjust, celebrate }
    }

    /// Draw the progress as the sleep screen onto `canvas`, cleared first:
    /// portrait, as the panel sleeps, so `canvas` is the portrait screen's
    /// size (`cfg`). False when the type to draw it with is missing.
    pub fn draw_sleep_progress(&self, idx: &PackIndex<'_>, canvas: &mut Canvas) -> bool {
        let Some(a) = clock::assets::embedded() else { return false };
        canvas.clear();
        let c = self.cfg;
        let insets = Insets { top: c.inset_top, right: c.inset_right, bottom: c.inset_bottom, left: c.inset_left };
        let l = face::Layout::new(canvas.width as u32, canvas.height as u32, insets);
        face::draw(canvas, &a, &l, &self.progress_facts(idx, false));
        true
    }

    /// The progress full screen in the app, laid out for the screen as it
    /// is held (side by side when sideways).
    pub(super) fn render_progress_view(&self, idx: &PackIndex<'_>, canvas: &mut Canvas, celebrate: bool) {
        let Some(a) = clock::assets::embedded() else { return };
        let c = self.base();
        let insets = Insets { top: c.inset_top, right: c.inset_right, bottom: c.inset_bottom, left: c.inset_left };
        let l = face::Layout::new(canvas.width as u32, canvas.height as u32, insets);
        face::draw(canvas, &a, &l, &self.progress_facts(idx, celebrate));
    }

    // ---------------------------------------------- Reading progress screen

    fn progress_rows(&self) -> Vec<(ProgressRow, &'static str)> {
        let khatam = self.state.progress.khatam;
        let page = self.state.page;
        let mut v = alloc::vec![(ProgressRow::Show, "Show my progress")];
        // Carrying on from here moves something: the khatam is elsewhere,
        // or there is none and this is not Al-Fatiha (that is a new one).
        if khatam.map_or(page > 1, |k| k.next != page) {
            v.push((ProgressRow::Here, "Continue khatam here"));
        }
        v.push((ProgressRow::New, if khatam.is_some() { "Start a new khatam" } else { "Start a khatam" }));
        v.push((ProgressRow::Sleep, "Sleep screen"));
        v
    }

    fn progress_value(&self, id: ProgressRow) -> String {
        let p = &self.state.progress;
        let page = self.state.page;
        match id {
            ProgressRow::Show => {
                let s = p.summary(self.today());
                let mut v = match p.khatam {
                    Some(k) => format!("khatam {}%", face::percent(k.done())),
                    None if s.just_completed() => String::from("khatam complete"),
                    None => String::from("no khatam yet"),
                };
                if s.streak >= 2 {
                    v.push_str(&format!(", {} days in a row", s.streak));
                }
                v
            }
            ProgressRow::Here => match p.khatam {
                Some(k) => format!("move it from page {} to {page}", k.next),
                None => format!("pick it up at page {page}"),
            },
            ProgressRow::New => String::from("from Al-Fatiha, page 1"),
            ProgressRow::Sleep => String::from(self.sleep_screen_label()),
        }
    }

    pub(super) fn handle_progress(&mut self, ev: Event, cursor: u8) -> Action {
        let rows = self.progress_rows();
        let n = rows.len() as u8;
        let cursor = cursor.min(n - 1);
        match ev {
            Event::Up | Event::Prev => {
                self.screen = Screen::Progress { cursor: (cursor + n - 1) % n };
                Action::Redraw { full: false }
            }
            Event::Down | Event::Next => {
                self.screen = Screen::Progress { cursor: (cursor + 1) % n };
                Action::Redraw { full: false }
            }
            Event::Tap { y, .. } => {
                let row = self.row_at(y);
                if row < n as u16 {
                    self.screen = Screen::Progress { cursor: row as u8 };
                    self.progress_activate(rows[row as usize].0, row as u8)
                } else if row == u16::MAX {
                    self.back_to_menu(MenuId::Progress)
                } else {
                    Action::None
                }
            }
            Event::Select => self.progress_activate(rows[cursor as usize].0, cursor),
            Event::Back | Event::Menu | Event::Swipe { .. } => self.back_to_menu(MenuId::Progress),
            _ => Action::None,
        }
    }

    fn progress_activate(&mut self, id: ProgressRow, cursor: u8) -> Action {
        let back = Box::new(Screen::Progress { cursor });
        let page = self.state.page;
        let khatam = self.state.progress.khatam;
        match id {
            ProgressRow::Show => {
                self.screen = Screen::ProgressView { celebrate: false };
                Action::Redraw { full: true }
            }
            ProgressRow::Here => {
                let (title, first) = match khatam {
                    Some(k) => ("Continue your khatam here?", format!("Your khatam moves from page {} to page {page}.", k.next)),
                    None => ("Pick up your khatam here?", format!("Your khatam goes on from page {page}, the pages before it counted as read.")),
                };
                let lines = alloc::vec![first, String::from("From here the pages you read in order move it on; reading elsewhere leaves it where it is.")];
                self.screen = Screen::Confirm { title: String::from(title), lines, action: Confirm::KhatamHere, back };
                Action::Redraw { full: false }
            }
            ProgressRow::New => match khatam {
                Some(k) => {
                    let lines = alloc::vec![
                        format!("The one at page {} ({}%) is set aside; the pages you have read stay counted.", k.next, face::percent(k.done())),
                        String::from("The new khatam begins at Al-Fatiha."),
                    ];
                    self.screen = Screen::Confirm { title: String::from("Start a new khatam?"), lines, action: Confirm::NewKhatam, back };
                    Action::Redraw { full: false }
                }
                None => self.confirm_khatam(Confirm::NewKhatam),
            },
            ProgressRow::Sleep => {
                self.state.settings.sleep_screen = self.next_sleep_screen();
                Action::Save
            }
        }
    }

    /// A khatam action, confirmed: carry it on from this page (and show the
    /// result), or begin a new one at Al-Fatiha (and go there).
    pub(super) fn confirm_khatam(&mut self, action: Confirm) -> Action {
        let today = self.today();
        if action == Confirm::KhatamHere {
            self.state.progress.move_khatam(self.state.page, today);
            self.screen = Screen::ProgressView { celebrate: false };
            return Action::Save;
        }
        self.state.progress.start_khatam(1, today);
        // Saved even when the reader is on page 1 already.
        self.jump(1);
        Action::Save
    }

    pub(super) fn render_progress_list(&self, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Reading progress");
        let rows = self.progress_rows();
        for (i, (id, label)) in rows.iter().enumerate() {
            ui.preference_outline(i as u16, i as u8 == cursor);
            ui.preference_row(i as u16, label, &self.progress_value(*id));
        }
        let n = rows.len() as u16;
        if self.sideways().is_some() {
            ui.notes(n, &["Pages read in order move your khatam on; review elsewhere counts toward your days."]);
        } else {
            ui.notes(
                n,
                &[
                    "Pages you read in order move your khatam on. Reading elsewhere, for review or anything else, counts toward your days and leaves the khatam where it is.",
                    "A page counts when you turn on from it after reading it.",
                ],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Persisted, View};
    use quran_pack::PAGE_COUNT;

    /// 2026-11-03 09:00 UTC.
    const T0: i64 = 1_793_696_400;

    fn app() -> App {
        let mut a = App::new(Persisted::default());
        a.caps.clock = true;
        a.now = Some(T0);
        a
    }

    /// Read the page on screen for `secs`, then turn on.
    fn read_on(a: &mut App, secs: i64) -> Action {
        a.now = Some(a.now.unwrap() + secs);
        a.turn(true)
    }

    #[test]
    fn pages_count_when_read_not_when_flipped_past() {
        let mut a = app();
        // Arriving at page 1 (a fresh reader opens at it).
        a.go_to(2);
        a.go_to(1);
        assert_eq!(read_on(&mut a, 90), Action::Save);
        let p = &a.state.progress;
        assert_eq!((p.total, p.khatam.unwrap().next), (1, 2), "Al-Fatiha read: a khatam begins");
        // A quick flip past page 2 is not reading it...
        read_on(&mut a, 3);
        assert_eq!((a.page(), a.state.progress.total), (3, 1));
        // ...but reading page 3 carries the khatam on past it.
        read_on(&mut a, 70);
        assert_eq!((a.state.progress.total, a.state.progress.khatam.unwrap().next), (2, 4));
        assert_eq!(a.state.progress.on(a.today().unwrap()).khatam, 2);
        // Half pages: the page counts on leaving its bottom half.
        a.state.settings.view = View::TopHalf;
        read_on(&mut a, 40);
        assert_eq!((a.page(), a.state.progress.total), (4, 2));
        read_on(&mut a, 40);
        assert_eq!((a.page(), a.state.progress.total), (5, 3));
        // Turning back counts nothing.
        a.now = Some(a.now.unwrap() + 100);
        a.turn(false);
        assert_eq!(a.state.progress.total, 3);
    }

    #[test]
    fn without_a_clock_every_turn_on_counts() {
        let mut a = App::new(Persisted::default());
        a.turn(true);
        a.turn(true);
        assert_eq!(a.state.progress.total, 2);
        assert_eq!(a.state.progress.khatam.unwrap().next, 3);
        assert!(a.state.progress.days.is_empty(), "no days without the date");
    }

    #[test]
    fn review_elsewhere_leaves_the_khatam() {
        let mut a = app();
        a.state.progress.start_khatam(300, a.today());
        a.jump(582);
        read_on(&mut a, 60);
        read_on(&mut a, 60);
        let p = &a.state.progress;
        assert_eq!((p.khatam.unwrap().next, p.total), (300, 2));
        assert_eq!(p.on(a.today().unwrap()).other, 2);
        // Back to the khatam by the places card, reading on moves it.
        a.jump(300);
        read_on(&mut a, 60);
        assert_eq!(a.state.progress.khatam.unwrap().next, 301);
    }

    #[test]
    fn the_last_page_completes_the_khatam_and_celebrates() {
        let mut a = app();
        a.state.progress.start_khatam(1, a.today());
        a.state.progress.move_khatam(PAGE_COUNT, None);
        a.jump(PAGE_COUNT);
        assert_eq!(read_on(&mut a, 120), Action::Save);
        assert_eq!(a.screen, Screen::ProgressView { celebrate: true });
        assert_eq!((a.state.progress.completed, a.state.progress.khatam), (1, None));
        assert!(a.full_view());
        // Any key: back to the page; another turn at the end counts nothing.
        a.handle_extra(Event::Next);
        assert_eq!(a.screen, Screen::Reading);
        assert_eq!(read_on(&mut a, 120), Action::None);
        assert_eq!(a.state.progress.total, 1);
        // It is all saved.
        let back = Persisted::from_text(&a.state.to_text());
        assert_eq!(back.progress, a.state.progress);
    }

    #[test]
    fn a_magnified_line_stays_put_when_the_last_page_counts() {
        let mut a = app();
        a.jump(PAGE_COUNT);
        a.zoom = Some(crate::app::Zoom { line: 14, forward: true });
        a.now = Some(T0 + 100);
        // No page record: line by line, past the last line counts the page.
        a.zoom_step(true, None);
        assert_eq!((a.page(), a.zoom.map(|z| z.line)), (PAGE_COUNT, Some(14)));
        assert_eq!(a.state.progress.total, 1);
    }

    #[test]
    fn reading_progress_screen_moves_and_restarts_the_khatam() {
        let mut a = app();
        a.screen = Screen::Menu { cursor: 0 };
        let i = a.menu().iter().position(|(id, _)| *id == MenuId::Progress).unwrap();
        let idx_bytes = quran_pack::PackModel::default().serialize();
        let idx = quran_pack::PackIndex::parse(&idx_bytes.idx).unwrap();
        a.activate_menu(i as u8, &idx);
        assert_eq!(a.screen, Screen::Progress { cursor: 0 });
        // On page 1 with no khatam: nothing to carry on from here.
        let ids = |a: &App| a.progress_rows().into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(&a), [ProgressRow::Show, ProgressRow::New, ProgressRow::Sleep]);
        // Mid-Quran: carry a khatam on from here, confirmed.
        a.jump(453);
        a.screen = Screen::Progress { cursor: 1 };
        assert_eq!(ids(&a)[1], ProgressRow::Here);
        a.handle_extra(Event::Select);
        assert!(matches!(a.screen, Screen::Confirm { action: Confirm::KhatamHere, .. }));
        assert_eq!(a.handle_extra(Event::Select), Some(Action::Save));
        assert_eq!(a.screen, Screen::ProgressView { celebrate: false });
        assert_eq!(a.state.progress.khatam.unwrap().next, 453);
        a.handle_extra(Event::Back);
        assert_eq!(a.screen, Screen::Progress { cursor: 0 });
        assert!(!ids(&a).contains(&ProgressRow::Here), "the khatam is on this page");
        // A new khatam: confirmed, then reading from Al-Fatiha.
        let new = ids(&a).iter().position(|&id| id == ProgressRow::New).unwrap() as u8;
        a.screen = Screen::Progress { cursor: new };
        a.handle_extra(Event::Select);
        assert!(matches!(a.screen, Screen::Confirm { action: Confirm::NewKhatam, .. }));
        a.handle_extra(Event::Back);
        assert_eq!(a.state.progress.khatam.unwrap().next, 453, "cancel keeps it");
        a.handle_extra(Event::Select);
        assert_eq!(a.handle_extra(Event::Select), Some(Action::Save));
        assert_eq!((a.screen.clone(), a.page()), (Screen::Reading, 1));
        assert_eq!(a.state.progress.khatam.unwrap(), crate::progress::Khatam { next: 1, started: a.today(), from_start: true });
        assert_eq!(a.places(), alloc::vec![453], "the page left is a place to go back to");
        // Back from the screen lands on its menu row.
        a.screen = Screen::Progress { cursor: 0 };
        a.handle_extra(Event::Back);
        let Screen::Menu { cursor } = a.screen else { panic!("not the menu") };
        assert_eq!(a.menu()[cursor as usize].0, MenuId::Progress);
    }

    #[test]
    fn the_sleep_screen_cycles_through_the_progress() {
        let mut a = app();
        a.screen = Screen::Progress { cursor: 0 };
        let sleep = a.progress_rows().iter().position(|(id, _)| *id == ProgressRow::Sleep).unwrap() as u8;
        a.screen = Screen::Progress { cursor: sleep };
        let mut seen = Vec::new();
        for _ in 0..3 {
            a.handle_extra(Event::Select);
            seen.push(a.state.settings.sleep_screen);
        }
        assert_eq!(seen, [SleepScreen::Clock, SleepScreen::Progress, SleepScreen::Hadith]);
        // Without an RTC the clock is skipped.
        a.caps.clock = false;
        a.handle_extra(Event::Select);
        assert_eq!(a.state.settings.sleep_screen, SleepScreen::Progress);
        assert!(a.sleep_progress());
        assert_eq!(Persisted::from_text(&a.state.to_text()).settings.sleep_screen, SleepScreen::Progress);
    }

    #[test]
    fn the_sleep_screen_and_the_view_draw() {
        let mut a = app();
        a.state.progress.start_khatam(1, a.today());
        for _ in 0..30 {
            read_on(&mut a, 60);
        }
        let model = quran_pack::PackModel::default().serialize();
        let idx = quran_pack::PackIndex::parse(&model.idx).unwrap();
        let mut c = Canvas::new(480, 800);
        assert!(a.draw_sleep_progress(&idx, &mut c));
        assert!(c.data.iter().filter(|&&v| v > 200).count() > 10_000);
        // Sideways the view is laid out for the long side.
        a.caps.sideways = true;
        a.state.settings.sideways = crate::app::Sideways::Left;
        a.screen = Screen::ProgressView { celebrate: false };
        let (w, h) = a.screen_size();
        let mut c = Canvas::new(w as usize, h as usize);
        a.render_progress_view(&idx, &mut c, false);
        assert_eq!((w, h), (800, 480));
        assert!(c.data.iter().filter(|&&v| v > 200).count() > 10_000);
    }
}
