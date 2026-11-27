//! Reading progress in the app: counting pages as they are read, the
//! Reading progress screen (show the progress, set a daily goal, carry the
//! khatam on from this page or begin a new one, choose it for the sleep
//! screen), the daily goals with the day each would finish the khatam, and
//! the progress full screen, in the app or as the sleep screen.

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
use crate::progress::finale;
use crate::progress::{Day, Read, JUZ_FIRSTS};
use crate::time;
use crate::uifont;
use crate::vector::{self, Mode};
use quran_pack::PAGE_COUNT;

/// Seconds a page must be on screen for a turn on from it to count it as
/// read; a turn sooner is a flip past it (looking for a place, a page
/// turned twice by mistake). Reading a Mushaf page takes a minute or more.
pub const MIN_READ_S: i64 = 20;

/// Reads of the khatam ending's ayah record before it goes without one.
pub const AYAH_TRIES: u8 = 3;

/// Rows of the Reading progress screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ProgressRow {
    Show,
    Goal,
    Here,
    New,
    Sleep,
    Ending,
}

/// The daily goals offered, pages of the khatam a day (0: none).
pub(super) const GOALS: [u16; 12] = [0, 1, 2, 3, 4, 5, 7, 10, 15, 20, 30, 40];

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
            self.begin_khatam_end(false);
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
        // Memorize's face goes the same way: drawn once, never woken for.
        matches!(self.state.settings.sleep_screen, SleepScreen::Progress | SleepScreen::Hifz) && clock::assets::embedded().is_some()
    }

    /// The sleep screen after the current one, for the rows that cycle
    /// them: hadith, the clock (with an RTC), reading progress.
    pub(super) fn next_sleep_screen(&self) -> SleepScreen {
        match self.state.settings.sleep_screen {
            SleepScreen::Hadith if self.caps.clock => SleepScreen::Clock,
            SleepScreen::Hadith | SleepScreen::Clock => SleepScreen::Progress,
            SleepScreen::Progress => SleepScreen::Hifz,
            SleepScreen::Hifz => SleepScreen::Hadith,
        }
    }

    /// The chosen sleep screen as the settings rows name it.
    pub(super) fn sleep_screen_label(&self) -> &'static str {
        match self.state.settings.sleep_screen {
            SleepScreen::Hadith => "hadith",
            SleepScreen::Clock => "clock",
            SleepScreen::Progress => "reading progress",
            SleepScreen::Hifz => "memorize",
        }
    }

    /// What the progress screen shows today; `live` in the app (see
    /// [`Facts::live`]).
    fn progress_facts(&self, idx: &PackIndex<'_>, celebrate: bool, live: bool) -> Facts {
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
        Facts { summary: p.summary(self.today()), juz, surah, hijri_adjust: self.state.settings.hijri_adjust, celebrate, live }
    }

    /// Draw the progress as the sleep screen onto `canvas`, cleared first:
    /// portrait, as the panel sleeps, so `canvas` is the portrait screen's
    /// size (`cfg`). False when the type to draw it with is missing.
    pub fn draw_sleep_progress(&self, idx: &PackIndex<'_>, canvas: &mut Canvas) -> bool {
        if self.state.settings.sleep_screen == SleepScreen::Hifz {
            self.draw_sleep_hifz(idx, canvas);
            // Level with the top of the title, at the text's right edge.
            self.sleep_battery_at(canvas, 40.0, 33.0, false);
            return true;
        }
        let Some(a) = clock::assets::embedded() else { return false };
        canvas.clear();
        let c = self.cfg;
        let insets = Insets { top: c.inset_top, right: c.inset_right, bottom: c.inset_bottom, left: c.inset_left };
        let l = face::Layout::new(canvas.width as u32, canvas.height as u32, insets);
        face::draw(canvas, &a, &l, &self.progress_facts(idx, false, false));
        // On the pattern band's corner, on a ground of its own.
        self.sleep_battery_at(canvas, 50.0, 56.0, true);
        true
    }

    /// The battery on a sleep card (a hadith), once `card` is drawn on
    /// `canvas`: at the right end of its heading line, in the heading's
    /// size. Nothing when the level is not known. The other sleep screens
    /// draw theirs themselves.
    pub fn draw_sleep_battery(&self, canvas: &mut Canvas, card: &crate::hadith::Card<'_>) {
        // The heading is the card's first line of text, the rule under it
        // as wide as the text below.
        let (Some(heading), Some(rule)) = (card.lines().find(|l| !l.is_rule()), card.lines().find(|l| l.is_rule())) else { return };
        let mid = heading.y as f32 - heading.em_px * 0.35;
        self.sleep_battery(canvas, rule.x1 as i32, libm::roundf(mid) as i32, heading.em_px / 12.5, false);
    }

    /// The battery on a sleep screen of the app's own (portrait, as the
    /// panel sleeps): ending `right` from the visible right edge with its
    /// middle `mid` from the visible top, in the units of a 480 x 800
    /// screen.
    fn sleep_battery_at(&self, canvas: &mut Canvas, right: f32, mid: f32, ground: bool) {
        let c = self.cfg;
        let (w, h) = (canvas.width as f32 - (c.inset_left + c.inset_right) as f32, canvas.height as f32 - (c.inset_top + c.inset_bottom) as f32);
        let s = (w / 480.0).min(h / 800.0);
        let x = canvas.width as f32 - c.inset_right as f32 - right * s;
        self.sleep_battery(canvas, libm::roundf(x) as i32, libm::roundf(c.inset_top as f32 + mid * s) as i32, s, ground);
    }

    /// The battery level: an outline filled to the level, then the
    /// percentage, ending at `right` with its middle on `cy`, `s` times
    /// its size on a 480 x 800 screen. `ground`: on a white capsule, to
    /// stand clear of a pattern. Nothing when the level is not known.
    fn sleep_battery(&self, canvas: &mut Canvas, right: i32, cy: i32, s: f32, ground: bool) {
        let Some(pct) = self.battery else { return };
        let pct = pct.min(100);
        let px = |v: f32| libm::roundf(v * s) as i32;
        let label = format!("{pct}%");
        let size = 13.0 * s;
        let text_w = crate::raster::ceil_i32(uifont::text_width_px(&label, size));
        let (bw, bh, nub, gap, line) = (px(24.0), px(11.0), px(2.0).max(1), px(6.0), px(1.5).max(1));
        let w = bw + nub + gap + text_w;
        let x = right - w;
        if ground {
            let (padx, pady) = (px(9.0), px(7.0));
            let (gx, gy, gw, gh) = (x - padx, cy - bh / 2 - pady, w + 2 * padx, bh + 2 * pady);
            canvas.fill_rect(gx, gy, gw, gh, 0);
            canvas.stroke_rounded_rect(gx, gy, gw, gh, gh / 2, line.max(2), 255);
        }
        let by = cy - bh / 2;
        canvas.fill_rect(x, by, bw, bh, 255);
        canvas.fill_rect(x + line, by + line, bw - 2 * line, bh - 2 * line, 0);
        canvas.fill_rect(x + bw, by + bh / 4, nub, bh - 2 * (bh / 4), 255);
        let room = bw - 4 * line;
        // An empty battery still shows a sliver.
        let fill = (room * pct as i32 / 100).max(line);
        canvas.fill_rect(x + 2 * line, by + 2 * line, fill, bh - 4 * line, 255);
        uifont::draw_text_px(canvas, &label, (x + bw + nub + gap) as f32, cy as f32 - size / 2.0 - 1.0, size, 255);
    }

    /// The progress full screen in the app, laid out for the screen as it
    /// is held (side by side when sideways).
    pub(super) fn render_progress_view(&self, idx: &PackIndex<'_>, canvas: &mut Canvas, celebrate: bool) {
        let Some(a) = clock::assets::embedded() else { return };
        let c = self.base();
        let insets = Insets { top: c.inset_top, right: c.inset_right, bottom: c.inset_bottom, left: c.inset_left };
        let l = face::Layout::new(canvas.width as u32, canvas.height as u32, insets);
        face::draw(canvas, &a, &l, &self.progress_facts(idx, celebrate, true));
    }

    // ---------------------------------------------- Reading progress screen

    /// The rows Reading progress shows, with their labels: "Continue
    /// khatam here" only when it would move something.
    fn progress_rows(&self) -> Vec<(ProgressRow, &'static str)> {
        let khatam = self.state.progress.khatam;
        let page = self.state.page;
        let mut v = alloc::vec![(ProgressRow::Show, "Show my progress"), (ProgressRow::Goal, "Daily goal")];
        // Carrying on from here moves something: the khatam is elsewhere,
        // or there is none and this is not Al-Fatiha (that is a new one).
        if khatam.map_or(page > 1, |k| k.next != page) {
            v.push((ProgressRow::Here, "Continue khatam here"));
        }
        v.push((ProgressRow::New, if khatam.is_some() { "Start a new khatam" } else { "Start a khatam" }));
        v.push((ProgressRow::Sleep, "Sleep screen"));
        v.push((ProgressRow::Ending, "Khatam ending"));
        v
    }

    /// The value under a Reading progress row: the khatam and the streak,
    /// the goal and today's pages, where the khatam would move, the sleep
    /// screen.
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
            ProgressRow::Goal => match (p.goal, p.summary(self.today()).khatam_today()) {
                (0, _) => String::from("not set"),
                (g, Some(done)) if p.khatam.is_some() => format!("{} a day; {done} done today", pages(g)),
                (g, _) => format!("{} a day", pages(g)),
            },
            ProgressRow::Here => match p.khatam {
                Some(k) => format!("move it from page {} to {page}", k.next),
                None => format!("pick it up at page {page}"),
            },
            ProgressRow::New => String::from("from Al-Fatiha, page 1"),
            ProgressRow::Sleep => String::from(self.sleep_screen_label()),
            ProgressRow::Ending => String::from("see how a khatam ends"),
        }
    }

    /// Events on Reading progress: move between the rows, open one, or go
    /// back to the menu.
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

    /// Open Reading progress row `id` (at `cursor`): the progress full
    /// screen, the goals, a confirmation before the khatam moves or starts
    /// again (none to start one when none is in progress), or the next
    /// sleep screen.
    fn progress_activate(&mut self, id: ProgressRow, cursor: u8) -> Action {
        let back = Box::new(Screen::Progress { cursor });
        let page = self.state.page;
        let khatam = self.state.progress.khatam;
        match id {
            ProgressRow::Show => {
                self.screen = Screen::ProgressView { celebrate: false };
                Action::Redraw { full: true }
            }
            ProgressRow::Goal => {
                let goal = self.state.progress.goal;
                // On the goal in force, else the nearest one offered below it.
                let at = GOALS.iter().rposition(|&g| g <= goal).unwrap_or(0);
                self.screen = Screen::Goal { cursor: at as u8 };
                Action::Redraw { full: false }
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
            ProgressRow::Ending => self.begin_khatam_end(true),
        }
    }

    // ------------------------------------------------------ the khatam ending

    /// Show the khatam ending, a new one: its seed mixes the frontend's
    /// randomness with the time and the reader's counts, so no two endings
    /// are alike. `preview`: from Reading progress, nothing completed.
    pub(super) fn begin_khatam_end(&mut self, preview: bool) -> Action {
        let now = self.now.unwrap_or(0);
        let p = &self.state.progress;
        let seed = finale::mix(&[self.entropy, now as u32, (now >> 32) as u32, p.completed as u32, p.total, self.state.page as u32]);
        // The next ending, even from the same moment, differs.
        self.entropy = finale::mix(&[self.entropy, seed]);
        self.khatam_ayah = None;
        self.ayah_misses = 0;
        self.screen = Screen::KhatamEnd { seed, step: 0, preview };
        Action::Redraw { full: true }
    }

    /// The ayah the khatam ending on screen shows and is still without:
    /// its global index and its record's place in `ayahs.bin`. The frontend
    /// reads those bytes and hands them to [`give_ayah`](Self::give_ayah)
    /// before it renders.
    pub fn wanted_ayah(&self, idx: &PackIndex<'_>) -> Option<(u16, quran_pack::Loc)> {
        let Screen::KhatamEnd { seed, .. } = self.screen else { return None };
        let a = finale::ayah(seed, idx)?;
        if self.khatam_ayah.as_ref().is_some_and(|(have, _)| *have == a) {
            return None;
        }
        Some((a, idx.ayah_idx(a).ok()?.loc))
    }

    /// The `ayahs.bin` record of ayah `ayah` (see [`wanted_ayah`](Self::wanted_ayah)),
    /// or empty when it could not be read: then it is wanted again on the
    /// next frame, up to [`AYAH_TRIES`] reads, and the ending goes without.
    pub fn give_ayah(&mut self, ayah: u16, record: &[u8]) {
        let glyphs: Vec<quran_pack::GlyphRec> = quran_pack::AyahData::parse(record).map(|d| d.glyphs().collect()).unwrap_or_default();
        if glyphs.is_empty() {
            self.ayah_misses = self.ayah_misses.saturating_add(1);
            if self.ayah_misses < AYAH_TRIES {
                return;
            }
        }
        self.khatam_ayah = Some((ayah, glyphs));
    }

    /// While the screen animates: how long after the panel has shown this
    /// frame to show the next ([`animate`](Self::animate)).
    pub fn frame_delay(&self) -> Option<u32> {
        match self.screen {
            Screen::KhatamEnd { step, .. } if step < finale::FINAL => Some(finale::FRAME_MS),
            _ => None,
        }
    }

    /// The next frame of an animating screen: redraw (the finished screen
    /// with a full refresh, for its grays).
    pub fn animate(&mut self) -> Action {
        match self.screen {
            Screen::KhatamEnd { seed, step, preview } if step < finale::FINAL => {
                let step = step + 1;
                self.screen = Screen::KhatamEnd { seed, step, preview };
                Action::Redraw { full: step == finale::FINAL }
            }
            _ => Action::None,
        }
    }

    /// Input on the khatam ending: while it draws, show it finished; once
    /// finished, go on to the progress (or back to Reading progress).
    pub(super) fn handle_khatam_end(&mut self, ev: Event, seed: u32, step: u8, preview: bool) -> Action {
        if ev == Event::Bookmark {
            return Action::None;
        }
        if step < finale::FINAL {
            self.screen = Screen::KhatamEnd { seed, step: finale::FINAL, preview };
        } else {
            self.khatam_ayah = None;
            self.screen = if preview { Screen::Progress { cursor: self.progress_rows().len() as u8 - 1 } } else { Screen::ProgressView { celebrate: true } };
        }
        Action::Redraw { full: true }
    }

    /// The khatam ending as it is at `step`.
    pub(super) fn render_khatam_end(&self, idx: &PackIndex<'_>, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache, seed: u32, step: u8) {
        let c = self.ui_cfg();
        let frame = finale::Frame {
            x: c.margin_left as f32,
            y: c.margin_top as f32,
            w: (c.width - c.margin_left - c.margin_right) as f32,
            h: (c.height - c.margin_top - c.margin_bottom) as f32,
        };
        let a = finale::ayah(seed, idx);
        let glyphs: &[quran_pack::GlyphRec] = match (&self.khatam_ayah, a) {
            (Some((have, g)), Some(a)) if *have == a => g,
            _ => &[],
        };
        let ayah_ref = match a.map(|a| idx.ayah_idx(a)) {
            Some(Ok(r)) => {
                let name = idx.surah(r.surah as u16).map(|s| s.name).unwrap_or_default();
                format!("{name} {}:{}", r.surah, r.ayah)
            }
            _ => String::new(),
        };
        let p = &self.state.progress;
        let mut subtitle = match self.screen {
            Screen::KhatamEnd { preview: true, .. } => String::from("A preview: each khatam ends its own way"),
            _ => format!("Alhamdulillah, your {} khatam", ordinal(p.completed as u32)),
        };
        if let (Screen::KhatamEnd { preview: false, .. }, Some((_, Some(days)))) = (&self.screen, p.last_done) {
            subtitle.push_str(&format!(", in {}", if days == 1 { String::from("a day") } else { format!("{days} days") }));
        }
        let words = finale::Words {
            subtitle,
            ayah: glyphs,
            ayah_ref,
            hadith: finale::hadith(seed),
            hint: if self.caps.buttons_only { "Press any key to go on" } else { "Tap to go on" },
        };
        finale::draw(canvas, fonts, cache, frame, &finale::Art::new(seed), step, &words);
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
        self.state.progress.arrive(1, true);
        Action::Save
    }

    // ------------------------------------------------------- daily goal

    fn progress_row(&self, id: ProgressRow) -> u8 {
        self.progress_rows().iter().position(|(r, _)| *r == id).unwrap_or(0) as u8
    }

    /// Events on the goal list; leaving it goes back to Reading progress.
    pub(super) fn handle_goal(&mut self, ev: Event, cursor: u8) -> Action {
        let n = GOALS.len() as u16;
        let a = self.handle_list(ev, cursor as u16, n, |app, i| app.pick_goal(i as usize), |c| Screen::Goal { cursor: c as u8 });
        if self.screen == Screen::Reading && a == (Action::Redraw { full: true }) {
            // Back from the list goes to Reading progress, not the page.
            self.screen = Screen::Progress { cursor: self.progress_row(ProgressRow::Goal) };
            return Action::Redraw { full: false };
        }
        a
    }

    fn pick_goal(&mut self, i: usize) -> Action {
        self.state.progress.goal = GOALS[i.min(GOALS.len() - 1)];
        self.screen = Screen::Progress { cursor: self.progress_row(ProgressRow::Goal) };
        Action::Save
    }

    /// How long the khatam would take at `goal` pages a day, and the day it
    /// would be complete: "khatam in 61 days, Sat 2 Jan". The one in
    /// progress from where it is; with none, one begun today.
    fn goal_finish(&self, goal: u16) -> String {
        if goal == 0 {
            return String::from("the date follows your pace");
        }
        let p = &self.state.progress;
        let s = p.summary(self.today());
        let left = p.khatam.map_or(PAGE_COUNT, |k| k.left());
        let finish = if p.khatam.is_some() { s.finish(goal as f32, left) } else { s.finish_new(goal as f32) };
        let mut v = String::from("khatam ");
        v.push_str(&how_long(left.div_ceil(goal) as u32));
        if let (Some(f), Some(today)) = (finish, s.today) {
            v.push_str(", ");
            v.push_str(&short_date(f, today));
        }
        v
    }

    /// The goal list: each goal with the khatam at it, the one in force
    /// starred, and a note on what counts toward it.
    pub(super) fn render_goal_list(&self, cursor: u8, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache) {
        let mut ui = Ui::new(self, fonts, canvas, cache);
        ui.title("Daily goal");
        let rows = self.rows();
        let n = GOALS.len() as u16;
        let cursor = cursor as u16;
        let first = cursor - cursor % rows;
        for r in 0..rows {
            let i = first + r;
            if i >= n {
                break;
            }
            let g = GOALS[i as usize];
            ui.row(r, i == cursor);
            ui.goal_row(r, &goal_label(g), &self.goal_finish(g), g == self.state.progress.goal);
        }
        ui.footer(first, n);
        if n < rows {
            let note = match self.state.progress.khatam {
                Some(k) => format!("Your khatam has {} left. Only its pages count toward the goal; review is extra.", pages(k.left())),
                None => String::from("With no khatam yet, these are for one begun today at Al-Fatiha."),
            };
            ui.notes(n, &[note.as_str()]);
        }
    }

    /// The Reading progress screen: its rows, and a note on how the khatam
    /// is followed.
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

/// A goal as the list names it (the list is of pages a day).
fn goal_label(g: u16) -> String {
    match g {
        0 => String::from("No goal"),
        20 => String::from("20 pages: a juz"),
        40 => String::from("40 pages: 2 juz"),
        n => pages(n),
    }
}

fn pages(n: u16) -> String {
    face::pages(n as u32)
}

/// How long `days` days of reading are: "today" (one day's), "in 34
/// days", "in 5 months".
fn how_long(days: u32) -> String {
    match days {
        0 | 1 => String::from("today"),
        2..=99 => format!("in {days} days"),
        _ => format!("in {} months", libm::roundf(days as f32 / 30.44) as u32),
    }
}

/// "Sat 2 Jan", and the year when it is not this one.
fn short_date(day: Day, today: Day) -> String {
    let d = time::civil_from_days(day as i64);
    let wd = time::weekday_from_days(day as i64) as usize;
    let month = time::MONTHS_EN[(d.month as usize).clamp(1, 12) - 1];
    let mut s = format!("{} {} {}", &time::WEEKDAYS_EN[wd][..3], d.day, &month[..3]);
    if d.year != time::civil_from_days(today as i64).year {
        s.push_str(&format!(" {}", d.year));
    }
    s
}

impl Ui<'_> {
    /// A daily goal: what it is, and the khatam at it, on two lines when the
    /// row is tall enough, else side by side; a star marks the one in force.
    fn goal_row(&mut self, r: u16, label: &str, value: &str, current: bool) {
        let (x, y, w, h) = self.row_rect(r);
        let tx = x + 34;
        let two = h >= 44;
        // Two lines: the label in a box 18 px tall, its descenders clear of
        // the 13 px value under it.
        let (big, small) = (18.0, 13.0);
        let label_mid = if two { y + 4 + 10 } else { y + h / 2 };
        if current {
            vector::star8((x + 18) as f32, label_mid as f32, 7.5, 0.0).fill(self.canvas, 255, Mode::Over);
        }
        if two {
            uifont::draw_text_px(self.canvas, label, tx as f32, (y + 3) as f32, big, 255);
            uifont::draw_text_px(self.canvas, value, tx as f32, (y + h) as f32 - small - 5.0, small, 200);
        } else {
            let ty = y + h / 2 - 7;
            uifont::draw_text(self.canvas, label, tx, ty, 2, 255);
            let vw = uifont::text_width(value, 2) as i32;
            uifont::draw_text(self.canvas, value, x + w - 14 - vw, ty, 2, 200);
        }
    }
}

/// "1st", "2nd", "3rd", "11th", "22nd".
fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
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
        assert_eq!((a.state.progress.total, a.state.progress.khatam), (1, None), "Al-Fatiha alone starts nothing");
        read_on(&mut a, 60);
        let p = &a.state.progress;
        assert_eq!((p.total, p.khatam.unwrap().next), (2, 3), "read on into al-Baqarah: a khatam begins");
        // A quick flip past page 3 is not reading it...
        read_on(&mut a, 3);
        assert_eq!((a.page(), a.state.progress.total), (4, 2));
        // ...but reading page 4 carries the khatam on past it.
        read_on(&mut a, 70);
        assert_eq!((a.state.progress.total, a.state.progress.khatam.unwrap().next), (3, 5));
        assert_eq!(a.state.progress.on(a.today().unwrap()).khatam, 2);
        // Half pages: the page counts on leaving its bottom half.
        a.state.settings.view = View::TopHalf;
        read_on(&mut a, 40);
        assert_eq!((a.page(), a.state.progress.total), (5, 3));
        read_on(&mut a, 40);
        assert_eq!((a.page(), a.state.progress.total), (6, 4));
        // Turning back counts nothing.
        a.now = Some(a.now.unwrap() + 100);
        a.turn(false);
        assert_eq!(a.state.progress.total, 4);
    }

    #[test]
    fn al_kahf_from_the_surah_list_on_a_friday_leaves_the_khatam() {
        let mut a = app();
        // A khatam two pages short of al-Kahf (293).
        a.state.progress.start_khatam(291, a.today());
        a.jump(291);
        // Friday: Menu, Surah, al-Kahf.
        let model = surah_pack();
        let idx = quran_pack::PackIndex::parse(&model.idx).unwrap();
        a.screen = Screen::SurahList { cursor: 17 };
        a.handle(Event::Select, &idx);
        assert_eq!(a.page(), 293);
        for _ in 0..12 {
            read_on(&mut a, 90);
        }
        let today = a.today().unwrap();
        assert_eq!(a.state.progress.khatam.unwrap().next, 291, "al-Kahf was not the khatam's");
        assert_eq!(a.state.progress.on(today).other, 12);
        // The places card takes the reader back; reading on there moves it.
        a.jump(291);
        read_on(&mut a, 90);
        assert_eq!(a.state.progress.khatam.unwrap().next, 292);
        // Once the khatam is at al-Kahf, the same jump is the khatam's.
        a.state.progress.move_khatam(293, None);
        a.jump(400);
        a.screen = Screen::SurahList { cursor: 17 };
        a.handle(Event::Select, &idx);
        read_on(&mut a, 90);
        assert_eq!(a.state.progress.khatam.unwrap().next, 294);
        // And it survives a restart (the X4 restarts at every wake).
        let woke = App::new(Persisted::from_text(&a.state.to_text()));
        assert!(woke.state.progress.on_khatam);
    }

    /// A pack with the surah table (al-Kahf, the 18th, on page 293).
    fn surah_pack() -> quran_pack::PackBytes {
        let surahs = (1..=114u16)
            .map(|id| quran_pack::SurahRec { id, first_page: if id == 18 { 293 } else { id.min(600) }, last_page: 0, first_ayah: 0, ayah_count: 1, name_glyph: 0, bismillah_pre: false, name: String::from("Surah") })
            .collect();
        quran_pack::PackModel { surahs, ..Default::default() }.serialize()
    }

    #[test]
    fn a_daily_goal_shows_how_long_the_khatam_takes() {
        let mut a = app();
        a.state.progress.start_khatam(1, a.today());
        for _ in 0..4 {
            read_on(&mut a, 90);
        }
        // 600 pages left; the goals say how long that is.
        assert_eq!(a.state.progress.khatam.unwrap().left(), 600);
        let today = a.today().unwrap();
        let s = a.state.progress.summary(Some(today));
        assert_eq!(a.goal_finish(10), format!("khatam in 60 days, {}", short_date(s.finish(10.0, 600).unwrap(), today)));
        assert_eq!(a.goal_finish(20), format!("khatam in 30 days, {}", short_date(s.finish(20.0, 600).unwrap(), today)));
        assert!(a.goal_finish(1).starts_with("khatam in 20 months, "), "{}", a.goal_finish(1));
        assert_eq!(a.goal_finish(0), "the date follows your pace");
        // Reading progress, Daily goal: the list opens on "no goal".
        a.screen = Screen::Progress { cursor: 0 };
        let row = a.progress_row(ProgressRow::Goal);
        a.screen = Screen::Progress { cursor: row };
        a.handle_extra(Event::Select);
        assert_eq!(a.screen, Screen::Goal { cursor: 0 });
        // Pick 10 pages a day (a tap on its row), saved, back on the row.
        let ten = GOALS.iter().position(|&g| g == 10).unwrap() as u16;
        let y = (a.ui_cfg().margin_top as f32 + a.row_h() * (1.2 + ten as f32 + 0.5)) as u16;
        assert_eq!(a.handle_extra(Event::Tap { x: 200, y }), Some(Action::Save));
        assert_eq!(a.state.progress.goal, 10);
        assert_eq!(a.screen, Screen::Progress { cursor: row });
        assert_eq!(a.progress_value(ProgressRow::Goal), "10 pages a day; 4 done today");
        assert_eq!(Persisted::from_text(&a.state.to_text()).progress.goal, 10);
        // Opening it again lands on the goal in force; Back changes nothing.
        a.handle_extra(Event::Select);
        assert_eq!(a.screen, Screen::Goal { cursor: ten as u8 });
        a.handle_extra(Event::Back);
        assert_eq!((a.screen.clone(), a.state.progress.goal), (Screen::Progress { cursor: row }, 10));
        // Every goal fits on one portrait page.
        a.screen = Screen::Goal { cursor: 0 };
        assert!(GOALS.len() as u16 <= a.rows());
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
        assert!(matches!(a.screen, Screen::KhatamEnd { step: 0, preview: false, .. }), "{:?}", a.screen);
        assert_eq!((a.state.progress.completed, a.state.progress.khatam), (1, None));
        assert!(a.full_view());
        // It draws itself frame by frame, the last with a full refresh...
        let mut frames = 0;
        while a.frame_delay().is_some() {
            frames += 1;
            let full = a.animate() == (Action::Redraw { full: true });
            assert_eq!(full, a.frame_delay().is_none());
        }
        assert_eq!(frames, finale::FINAL);
        assert_eq!(a.animate(), Action::None);
        // ...then any key shows the progress, and another the page.
        a.handle_extra(Event::Next);
        assert_eq!(a.screen, Screen::ProgressView { celebrate: true });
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
        assert_eq!(ids(&a), [ProgressRow::Show, ProgressRow::Goal, ProgressRow::New, ProgressRow::Sleep, ProgressRow::Ending]);
        // Mid-Quran: carry a khatam on from here, confirmed.
        a.jump(453);
        assert_eq!(ids(&a)[2], ProgressRow::Here);
        a.screen = Screen::Progress { cursor: 2 };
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

    /// The sleep screen row cycles hadith, clock, progress, Memorize; without an RTC the clock is skipped.
    #[test]
    fn the_sleep_screen_cycles_through_the_progress() {
        let mut a = app();
        a.screen = Screen::Progress { cursor: 0 };
        let sleep = a.progress_rows().iter().position(|(id, _)| *id == ProgressRow::Sleep).unwrap() as u8;
        a.screen = Screen::Progress { cursor: sleep };
        let mut seen = Vec::new();
        for _ in 0..4 {
            a.handle_extra(Event::Select);
            seen.push(a.state.settings.sleep_screen);
        }
        assert_eq!(seen, [SleepScreen::Clock, SleepScreen::Progress, SleepScreen::Hifz, SleepScreen::Hadith]);
        // Memorize's face is saved and drawn through the progress's path.
        a.state.settings.sleep_screen = SleepScreen::Hifz;
        assert!(a.sleep_progress());
        assert_eq!(Persisted::from_text(&a.state.to_text()).settings.sleep_screen, SleepScreen::Hifz);
        a.state.settings.sleep_screen = SleepScreen::Hadith;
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

    #[test]
    fn the_sleep_screens_show_the_battery_when_it_is_known() {
        let mut a = app();
        let model = quran_pack::PackModel::default().serialize();
        let idx = quran_pack::PackIndex::parse(&model.idx).unwrap();
        for screen in [SleepScreen::Progress, SleepScreen::Hifz] {
            a.state.settings.sleep_screen = screen;
            let draw = |a: &App| {
                let mut c = Canvas::new(480, 800);
                assert!(a.draw_sleep_progress(&idx, &mut c));
                c
            };
            a.battery = None;
            let without = draw(&a);
            a.battery = Some(64);
            let with = draw(&a);
            // It changes the top right corner and nothing else.
            let changed: Vec<(usize, usize)> = (0..800usize).flat_map(|y| (0..480usize).map(move |x| (x, y))).filter(|&(x, y)| without.get(x, y) != with.get(x, y)).collect();
            assert!(!changed.is_empty(), "{screen:?}");
            assert!(changed.iter().all(|&(x, y)| x > 330 && y < 90), "{screen:?}");
            // A lower level fills less of the outline.
            a.battery = Some(5);
            let low = draw(&a);
            let ink = |c: &Canvas| c.data.iter().filter(|&&v| v > 200).count();
            assert!(ink(&low) != ink(&with), "{screen:?}");
        }
        // A card: at the right end of its heading line, above the rule.
        let mut w = crate::hadith::Writer::new(480, 800);
        w.add_font(1, 1000, "hadith/font.ttf");
        w.begin_card(7);
        w.line(1, 11.0, 41, 180, 300, &[]);
        w.rule(54, 29, 451, 1);
        w.end_card();
        let bytes = w.finish();
        let cards = crate::hadith::Cards::parse(&bytes).unwrap();
        let card = cards.card(0).unwrap();
        let mut c = Canvas::new(480, 800);
        a.battery = Some(64);
        a.draw_sleep_battery(&mut c, &card);
        let inked: Vec<(usize, usize)> = (0..800usize).flat_map(|y| (0..480usize).map(move |x| (x, y))).filter(|&(x, y)| c.get(x, y) > 0).collect();
        assert!(!inked.is_empty());
        assert!(inked.iter().all(|&(x, y)| x > 380 && x <= 451 && y > 25 && y < 54), "{:?}", inked.iter().map(|p| p.1).max());
        a.battery = None;
        let mut c = Canvas::new(480, 800);
        a.draw_sleep_battery(&mut c, &card);
        assert!(c.data.iter().all(|&v| v == 0));
    }

    #[test]
    fn the_header_bar_can_count_the_days_pages_toward_the_goal() {
        use crate::app::HeaderProgress;
        let mut a = app();
        a.state.settings.header_progress = HeaderProgress::Goal;
        // No goal, or no khatam: nothing of the day's to show.
        assert_eq!(a.frame_key().goal, None);
        a.state.progress.goal = 3;
        assert_eq!(a.frame_key().goal, None);
        a.state.progress.start_khatam(1, a.today());
        a.go_to(1);
        assert_eq!(a.frame_key().goal, Some((0, 3)));
        read_on(&mut a, 60);
        read_on(&mut a, 60);
        assert_eq!(a.frame_key().goal, Some((2, 3)));
        // The frame drawn ahead of a turn takes this page as read, so it
        // is the frame the turn shows; a flip past it is not.
        let mut ahead = a.clone();
        ahead.assume_read();
        ahead.turn(true);
        assert_eq!(ahead.frame_key().goal, Some((3, 3)));
        let mut flipped = a.clone();
        read_on(&mut flipped, 2);
        assert_eq!(flipped.frame_key().goal, Some((2, 3)));
        read_on(&mut a, 60);
        assert_eq!(a.frame_key(), ahead.frame_key());
        // Another bar: the count is no part of the frame.
        a.state.settings.header_progress = HeaderProgress::Surah;
        assert_eq!(a.frame_key().goal, None);
        let mut b = a.clone();
        b.assume_read();
        read_on(&mut b, 2);
        assert_eq!(b.state.progress.total, a.state.progress.total, "only the goal bar's frame assumes the read");
        // The setting goes round through it and is kept.
        a.state.settings.header_progress = HeaderProgress::Goal;
        assert_eq!(Persisted::from_text(&a.state.to_text()).settings.header_progress, HeaderProgress::Goal);
        assert_eq!(crate::app::goal_label(2, 3), "2 of 3 today");
        assert_eq!(crate::app::goal_label(3, 3), "goal met");
        assert_eq!(crate::app::goal_label(5, 3), "goal met, +2");
    }

    /// A pack index of `n` ayahs, ayah `i`'s record `glyphs(i)` glyphs long.
    fn ayah_pack(n: u16, glyphs: impl Fn(u16) -> usize) -> quran_pack::PackBytes {
        let ayahs = (0..n)
            .map(|i| (i, quran_pack::AyahModel { ayah: i + 1, page: 1, glyphs: alloc::vec![quran_pack::GlyphRec::default(); glyphs(i)], ..Default::default() }))
            .collect();
        quran_pack::PackModel { ayahs, ..Default::default() }.serialize()
    }

    #[test]
    fn each_khatam_ending_is_its_own_and_its_ayah_fits() {
        let pack = ayah_pack(quran_pack::AYAH_COUNT, |i| if i % 3 == 0 { 40 } else { 400 });
        let idx = quran_pack::PackIndex::parse(&pack.idx).unwrap();
        let mut a = app();
        let mut seeds = alloc::collections::BTreeSet::new();
        let mut ayahs = alloc::collections::BTreeSet::new();
        for _ in 0..50 {
            a.begin_khatam_end(true);
            let Screen::KhatamEnd { seed, .. } = a.screen else { panic!() };
            seeds.insert(seed);
            let (ayah, loc) = a.wanted_ayah(&idx).expect("the ending wants its ayah");
            assert_eq!(ayah % 3, 0, "only ayahs that fit: {ayah}");
            ayahs.insert(ayah);
            let rec = &pack.ayahs[loc.offset as usize..(loc.offset + loc.len) as usize];
            a.give_ayah(ayah, rec);
            assert_eq!(a.wanted_ayah(&idx), None, "read once");
            assert_eq!(a.khatam_ayah.as_ref().map(|(_, g)| g.len()), Some(40));
        }
        // Even at the same moment, every ending is new.
        assert_eq!(seeds.len(), 50);
        assert!(ayahs.len() > 30, "{}", ayahs.len());
    }

    #[test]
    fn the_ending_finds_the_one_ayah_that_fits_or_goes_without() {
        let one = ayah_pack(quran_pack::AYAH_COUNT, |i| if i == 4321 { 40 } else { 400 });
        let idx = quran_pack::PackIndex::parse(&one.idx).unwrap();
        for seed in 0..20 {
            assert_eq!(finale::ayah(seed, &idx), Some(4321));
        }
        let none = ayah_pack(quran_pack::AYAH_COUNT, |_| 400);
        let idx = quran_pack::PackIndex::parse(&none.idx).unwrap();
        assert_eq!(finale::ayah(7, &idx), None);
        let mut a = app();
        a.begin_khatam_end(true);
        assert_eq!(a.wanted_ayah(&idx), None);
    }

    #[test]
    fn an_ayah_that_failed_to_read_is_read_again_a_few_times() {
        let pack = ayah_pack(quran_pack::AYAH_COUNT, |_| 40);
        let idx = quran_pack::PackIndex::parse(&pack.idx).unwrap();
        let mut a = app();
        a.begin_khatam_end(false);
        let (ayah, _) = a.wanted_ayah(&idx).unwrap();
        for _ in 1..AYAH_TRIES {
            a.give_ayah(ayah, &[]);
            assert_eq!(a.wanted_ayah(&idx).map(|w| w.0), Some(ayah), "wanted again");
        }
        a.give_ayah(ayah, &[]);
        assert_eq!(a.wanted_ayah(&idx), None, "given up");
        // A new ending starts its count afresh.
        a.begin_khatam_end(false);
        let (ayah, _) = a.wanted_ayah(&idx).unwrap();
        a.give_ayah(ayah, &[]);
        assert!(a.wanted_ayah(&idx).is_some());
    }

    #[test]
    fn a_key_while_the_ending_draws_shows_it_finished() {
        let mut a = app();
        let ending = a.screen_rows_ending();
        a.screen = Screen::Progress { cursor: ending };
        assert_eq!(a.handle_extra(Event::Select), Some(Action::Redraw { full: true }));
        let Screen::KhatamEnd { seed, step: 0, preview: true } = a.screen else { panic!("{:?}", a.screen) };
        a.animate();
        assert_eq!(a.handle_extra(Event::Next), Some(Action::Redraw { full: true }));
        assert_eq!(a.screen, Screen::KhatamEnd { seed, step: finale::FINAL, preview: true });
        assert_eq!(a.frame_delay(), None);
        // The bookmark key does nothing; any other goes back where it came from.
        assert_eq!(a.handle_extra(Event::Bookmark), Some(Action::None));
        a.handle_extra(Event::Select);
        assert_eq!(a.screen, Screen::Progress { cursor: ending });
    }

    #[test]
    fn ordinals() {
        let v: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 101, 111].iter().map(|&n| ordinal(n)).collect();
        assert_eq!(v, ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "23rd", "101st", "111th"]);
    }

    impl App {
        fn screen_rows_ending(&self) -> u8 {
            self.progress_rows().iter().position(|(id, _)| *id == ProgressRow::Ending).unwrap() as u8
        }
    }
}
