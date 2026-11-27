//! Reading progress: the khatam being read, the pages read day by day and
//! the run of days with reading, kept in the state file; and the sleep
//! screen that shows them ([`face`]).
//!
//! The app counts a page as read when the reader turns on from it after
//! reading it (see `App::note_read`). The khatam follows the reader through
//! the Quran in order: reading its next page moves it on, and so does a
//! page or two past it reached by turning pages from it (a page turned
//! twice by mistake). Reading anywhere else (review, al-Kahf on a Friday)
//! counts toward the day's pages and the streak and leaves the khatam where
//! it is, unless the khatam has come to that very page: a jump there is
//! where it carries on. A khatam begins when Al-Fatiha and the first page
//! of al-Baqarah are read in order with none in progress (or by hand, from
//! the Reading progress screen) and is complete once page 604 is read.
//!
//! A daily goal (pages of the khatam a day) sets the pace the finishing
//! date is reckoned at; the screen shows the day's pages against it.

pub mod face;
pub mod finale;
mod hadith_en;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use quran_pack::PAGE_COUNT;

/// A calendar day where the reader is: days since 1970-01-01, local time.
pub type Day = i32;

/// Days of counts kept: the week shown, the pace's two weeks, and slack.
pub const DAYS_KEPT: i32 = 35;
/// Pages past the khatam's next page that still continue it.
pub const SKIP: u16 = 2;
/// Days the pace is averaged over.
pub const PACE_DAYS: i32 = 14;
/// A projection further out than this is not shown.
const MAX_DAYS_AHEAD: i32 = 3 * 365;

/// The khatam in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Khatam {
    /// The next page to read, 1..=604.
    pub next: u16,
    /// The day it began, when the clock was set then.
    pub started: Option<Day>,
    /// Begun at Al-Fatiha (else taken up part way, at a page).
    pub from_start: bool,
}

impl Khatam {
    /// Pages of it behind the reader.
    pub fn done(&self) -> u16 {
        self.next.saturating_sub(1).min(PAGE_COUNT)
    }

    /// Pages still to read.
    pub fn left(&self) -> u16 {
        PAGE_COUNT - self.done()
    }
}

/// Pages read on one day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DayCount {
    pub day: Day,
    /// Pages of the khatam.
    pub khatam: u16,
    /// Every other page: review, or reading with no khatam in progress.
    pub other: u16,
}

impl DayCount {
    pub fn pages(&self) -> u32 {
        self.khatam as u32 + self.other as u32
    }
}

/// What reading a page did to the khatam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    /// Nothing: the page is outside it, or none is in progress.
    Other,
    /// It moved on (or began, at page 1).
    Khatam,
    /// It is complete.
    Completed,
}

/// Everything about the reader's progress that survives a restart.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Progress {
    pub khatam: Option<Khatam>,
    /// Khatams completed.
    pub completed: u16,
    /// The last khatam completed: the day, and how many days it took when
    /// it was read from Al-Fatiha with the clock set.
    pub last_done: Option<(Day, Option<u16>)>,
    /// Pages read in all.
    pub total: u32,
    /// The first day a page was counted on.
    pub since: Option<Day>,
    /// Pages a day, oldest first, the last [`DAYS_KEPT`] days; days
    /// without reading are left out.
    pub days: Vec<DayCount>,
    /// Days in a row with reading, the last of them `streak_end`.
    pub streak: u16,
    pub streak_end: Day,
    pub best_streak: u16,
    /// Pages of the khatam the reader means to read a day (0: no goal).
    pub goal: u16,
    /// The reader is reading on through the khatam: the page on screen was
    /// reached by turning pages from the khatam's next page, with no jump
    /// since. Only then do pages skipped on the way still continue it.
    pub on_khatam: bool,
}

impl Progress {
    /// The reader came to `page`, by a jump (a list, Go to page, a place,
    /// a bookmark: `jumped`) or by turning pages. Coming to the khatam's
    /// next page puts the reader on it; a jump anywhere else takes them
    /// off. With no khatam in progress (or one left at its last page) the
    /// next one starts at Al-Fatiha.
    pub fn arrive(&mut self, page: u16, jumped: bool) {
        if jumped {
            self.on_khatam = false;
        }
        let start = match self.khatam {
            Some(k) => page == k.next || (k.next == PAGE_COUNT && page == 1),
            None => page == 1,
        };
        if start {
            self.on_khatam = true;
        }
    }

    /// The reader turned on from `page` having read it; `day` is today
    /// when the clock is set (without it only the khatam and the total
    /// move).
    pub fn read(&mut self, page: u16, day: Option<Day>) -> Read {
        let page = page.clamp(1, PAGE_COUNT);
        self.total = self.total.saturating_add(1);
        let on = self.on_khatam;
        let mut finished_before = false;
        let read = match self.khatam {
            Some(k) if page == k.next || (on && page > k.next && page <= k.next.saturating_add(SKIP)) => {
                self.khatam = Some(Khatam { next: page + 1, ..k });
                Read::Khatam
            }
            // Al-Fatiha, then the first page of al-Baqarah read on from it:
            // a khatam begins (Al-Fatiha alone, recited for itself, does
            // not). One left with only its last page to read is complete:
            // that page was read, just not turned on from.
            k if page == 2 && on && k.is_none_or(|k| k.next == PAGE_COUNT) => {
                if k.is_some() {
                    self.complete(day);
                    finished_before = true;
                }
                self.khatam = Some(Khatam { next: 3, started: day, from_start: true });
                self.on_khatam = true;
                Read::Khatam
            }
            _ => Read::Other,
        };
        if let Some(d) = day {
            self.count_day(d, read == Read::Khatam);
        }
        if matches!(self.khatam, Some(k) if k.next > PAGE_COUNT) {
            self.complete(day);
            return Read::Completed;
        }
        if finished_before { Read::Completed } else { read }
    }

    /// The khatam in progress is complete on `day`: counted, with the days
    /// it took when it was read from Al-Fatiha with the clock set.
    fn complete(&mut self, day: Option<Day>) {
        self.on_khatam = false;
        let Some(k) = self.khatam.take() else { return };
        self.completed = self.completed.saturating_add(1);
        let took = match (day, k.started) {
            (Some(d), Some(s)) if k.from_start && d >= s => Some((d - s + 1).min(u16::MAX as i32) as u16),
            _ => None,
        };
        self.last_done = day.map(|d| (d, took));
    }

    /// Begin a khatam at `page`: page 1 starts a new one from Al-Fatiha;
    /// another page takes one up part way, as if the pages before it were
    /// read. A khatam in progress is set aside.
    pub fn start_khatam(&mut self, page: u16, day: Option<Day>) {
        let next = page.clamp(1, PAGE_COUNT);
        self.khatam = Some(Khatam { next, started: day, from_start: next == 1 });
    }

    /// Move the khatam in progress to `page`, where the reader is (it
    /// carries on from there); with none in progress, take one up there.
    pub fn move_khatam(&mut self, page: u16, day: Option<Day>) {
        match self.khatam.as_mut() {
            Some(k) => k.next = page.clamp(1, PAGE_COUNT),
            None => self.start_khatam(page, day),
        }
        self.on_khatam = true;
    }

    /// Count a page read on `day`, of the khatam or not: the day's tally,
    /// the days kept, the streak.
    fn count_day(&mut self, day: Day, khatam: bool) {
        self.since = Some(self.since.map_or(day, |s| s.min(day)));
        let i = match self.days.binary_search_by_key(&day, |d| d.day) {
            Ok(i) => i,
            Err(i) => {
                self.days.insert(i, DayCount { day, ..DayCount::default() });
                i
            }
        };
        let d = &mut self.days[i];
        if khatam {
            d.khatam = d.khatam.saturating_add(1);
        } else {
            d.other = d.other.saturating_add(1);
        }
        // The last weeks only; a day ahead of today is left by a clock that
        // ran ahead and was put right.
        self.days.retain(|d| d.day > day - DAYS_KEPT && d.day <= day + 1);
        if self.streak == 0 || day > self.streak_end + 1 {
            self.streak = 1;
            self.streak_end = day;
        } else if day == self.streak_end + 1 {
            self.streak = self.streak.saturating_add(1);
            self.streak_end = day;
        }
        self.best_streak = self.best_streak.max(self.streak);
    }

    /// The pages read on `day`.
    pub fn on(&self, day: Day) -> DayCount {
        self.days.iter().find(|d| d.day == day).copied().unwrap_or(DayCount { day, ..DayCount::default() })
    }

    /// Days in a row with reading up to `today`: a run is still alive on
    /// the day after its last day (there is time to read yet).
    pub fn streak_on(&self, today: Day) -> u16 {
        if self.streak > 0 && today - self.streak_end <= 1 { self.streak } else { 0 }
    }

    /// Pages a day over the last [`PACE_DAYS`] days, counted by `pages`,
    /// from `from` at the earliest; today counts once something was read
    /// on it. None when nothing was read in that time.
    fn pace(&self, today: Day, from: Option<Day>, pages: impl Fn(&DayCount) -> u32) -> Option<f32> {
        let end = if pages(&self.on(today)) > 0 { today } else { today - 1 };
        let mut start = end - (PACE_DAYS - 1);
        for f in [from, self.since].into_iter().flatten() {
            start = start.max(f);
        }
        if end < start {
            return None;
        }
        let sum: u32 = self.days.iter().filter(|d| d.day >= start && d.day <= end).map(&pages).sum();
        (sum > 0).then(|| sum as f32 / (end - start + 1) as f32)
    }

    /// The numbers the progress screen shows for `today` (None: the clock
    /// is not set, so only the khatam and the totals are known).
    pub fn summary(&self, today: Option<Day>) -> Summary {
        let mut s = Summary {
            today,
            khatam: self.khatam,
            completed: self.completed,
            last_done: self.last_done,
            week: Vec::new(),
            streak: 0,
            best_streak: self.best_streak,
            pace: None,
            pace_all: None,
            total: self.total,
            goal: self.goal,
        };
        if let Some(t) = today {
            s.week = (t - 6..=t).map(|d| self.on(d)).collect();
            s.streak = self.streak_on(t);
            s.pace = self.khatam.and_then(|k| self.pace(t, k.started, |d| d.khatam as u32));
            s.pace_all = self.pace(t, None, DayCount::pages);
        }
        s
    }

    /// Write the `key=value` lines of the state file.
    pub fn write(&self, out: &mut String) {
        let opt = |v: Option<i32>| v.map_or(String::from("-"), |v| alloc::format!("{v}"));
        match self.khatam {
            Some(k) => {
                let _ = writeln!(out, "khatam={},{},{}", k.next, opt(k.started), if k.from_start { "start" } else { "page" });
            }
            None => {
                let _ = writeln!(out, "khatam=off");
            }
        }
        let (done_day, took) = match self.last_done {
            Some((d, t)) => (Some(d), t.map(i32::from)),
            None => (None, None),
        };
        let _ = writeln!(out, "khatams={},{},{}", self.completed, opt(done_day), opt(took));
        let _ = writeln!(out, "read_total={}", self.total);
        let _ = writeln!(out, "read_since={}", opt(self.since));
        let _ = write!(out, "read_days=");
        for (i, d) in self.days.iter().enumerate() {
            let _ = write!(out, "{}{}:{}:{}", if i > 0 { "," } else { "" }, d.day, d.khatam, d.other);
        }
        let _ = writeln!(out);
        let _ = writeln!(out, "streak={},{},{}", self.streak, self.streak_end, self.best_streak);
        let _ = writeln!(out, "goal={}", self.goal);
        let _ = writeln!(out, "on_khatam={}", self.on_khatam as u8);
    }

    /// Take one line of the state file; false when the key is not one of
    /// these. Values that do not parse leave the defaults.
    pub fn read_key(&mut self, key: &str, v: &str) -> bool {
        let day = |s: &str| s.trim().parse::<Day>().ok();
        match key {
            "khatam" => {
                let f: Vec<&str> = v.split(',').map(str::trim).collect();
                self.khatam = match f[..] {
                    [next, started, kind] => next.parse::<u16>().ok().filter(|n| (1..=PAGE_COUNT).contains(n)).map(|next| Khatam {
                        next,
                        started: day(started),
                        from_start: kind == "start",
                    }),
                    _ => None,
                };
            }
            "khatams" => {
                let f: Vec<&str> = v.split(',').collect();
                self.completed = f.first().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
                let took = f.get(2).and_then(|t| t.trim().parse::<u16>().ok());
                self.last_done = f.get(1).and_then(|d| day(d)).map(|d| (d, took));
            }
            "read_total" => self.total = v.parse().unwrap_or(0),
            "read_since" => self.since = day(v),
            "read_days" => {
                self.days = v
                    .split(',')
                    .filter_map(|e| {
                        let mut f = e.split(':').map(|n| n.trim());
                        let day = f.next()?.parse().ok()?;
                        Some(DayCount { day, khatam: f.next()?.parse().ok()?, other: f.next()?.parse().ok()? })
                    })
                    .collect();
                self.days.sort_unstable_by_key(|d| d.day);
                self.days.dedup_by_key(|d| d.day);
                let n = self.days.len();
                if n > DAYS_KEPT as usize {
                    self.days.drain(..n - DAYS_KEPT as usize);
                }
            }
            "streak" => {
                let f: Vec<u32> = v.split(',').filter_map(|n| n.trim().parse::<i64>().ok()).map(|n| n.clamp(0, u32::MAX as i64) as u32).collect();
                if let [len, end, best] = f[..] {
                    self.streak = len.min(u16::MAX as u32) as u16;
                    self.streak_end = end.min(i32::MAX as u32) as Day;
                    self.best_streak = (best.min(u16::MAX as u32) as u16).max(self.streak);
                }
            }
            "goal" => self.goal = v.parse::<u16>().map(|g| g.min(PAGE_COUNT)).unwrap_or(0),
            "on_khatam" => self.on_khatam = v == "1",
            _ => return false,
        }
        true
    }
}

/// The numbers the progress screen shows, for one day.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    /// None when the clock is not set.
    pub today: Option<Day>,
    pub khatam: Option<Khatam>,
    pub completed: u16,
    pub last_done: Option<(Day, Option<u16>)>,
    /// The last seven days, today last (empty without the date).
    pub week: Vec<DayCount>,
    /// Days in a row with reading, still alive today.
    pub streak: u16,
    pub best_streak: u16,
    /// Khatam pages a day lately (see [`PACE_DAYS`]).
    pub pace: Option<f32>,
    /// All pages a day lately.
    pub pace_all: Option<f32>,
    pub total: u32,
    /// Pages of the khatam a day the reader aims for (0: none).
    pub goal: u16,
}

impl Summary {
    /// The day the khatam would be complete reading `pace` pages a day
    /// (a day's pages are read in one go: a day with pages read today
    /// finishes no sooner than tomorrow).
    pub fn finish(&self, pace: f32, left: u16) -> Option<Day> {
        let today = self.today?;
        if pace.is_nan() || pace <= 0.0 || left == 0 {
            return None;
        }
        let days = libm::ceilf(left as f32 / pace).max(1.0);
        if days > MAX_DAYS_AHEAD as f32 {
            return None;
        }
        let read_today = self.week.last().is_some_and(|d| d.khatam > 0);
        Some(today + days as Day - if read_today { 0 } else { 1 })
    }

    /// The day a khatam begun today would be complete at `pace` pages a day.
    pub fn finish_new(&self, pace: f32) -> Option<Day> {
        let today = self.today?;
        if pace.is_nan() || pace <= 0.0 {
            return None;
        }
        let days = libm::ceilf(PAGE_COUNT as f32 / pace).max(1.0);
        (days <= MAX_DAYS_AHEAD as f32).then(|| today + days as Day - 1)
    }

    /// The last khatam was completed within the week and no new one has
    /// begun: the screen congratulates.
    pub fn just_completed(&self) -> bool {
        match (self.khatam, self.last_done, self.today) {
            (None, Some((d, _)), Some(t)) => (0..=7).contains(&(t - d)),
            _ => false,
        }
    }

    /// Pages read in the last seven days: (khatam, other).
    pub fn week_pages(&self) -> (u32, u32) {
        self.week.iter().fold((0, 0), |(k, o), d| (k + d.khatam as u32, o + d.other as u32))
    }

    /// Days with reading in the last seven.
    pub fn week_days(&self) -> u32 {
        self.week.iter().filter(|d| d.pages() > 0).count() as u32
    }

    /// Pages of the khatam read today, what the daily goal counts (review
    /// is extra). None without the date.
    pub fn khatam_today(&self) -> Option<u32> {
        self.today.map(|_| self.week.last().map_or(0, |d| d.khatam as u32))
    }
}

/// The juz of `page` from the juz table's first pages (1-based; the juz
/// whose first page is the last at or before `page`).
pub fn juz_of(page: u16, firsts: &[u16; 30]) -> u8 {
    (firsts.iter().rposition(|&f| f != 0 && f <= page).unwrap_or(0) + 1) as u8
}

/// Juz `j`'s pages (1-based): its first page to the page before the next
/// juz's first, or to the last page for the 30th.
pub fn juz_pages(j: u8, firsts: &[u16; 30]) -> (u16, u16) {
    let j = j.clamp(1, 30) as usize;
    let first = firsts[j - 1].max(1);
    let last = if j == 30 { PAGE_COUNT } else { firsts[j].max(first + 1) - 1 };
    (first, last.max(first))
}

/// The first pages of the 30 juz of the Madinah Mushaf, used when a pack
/// has no juz table.
pub const JUZ_FIRSTS: [u16; 30] = [
    1, 22, 42, 62, 82, 102, 121, 142, 162, 182, 201, 222, 242, 262, 282, 302, 322, 342, 362, 382, 402, 422, 442, 462, 482, 502, 522, 542, 562, 582,
];

#[cfg(test)]
mod tests {
    use super::*;

    const D: Day = 20_395; // 2025-11-03

    /// Read `pages` in order: the first reached by a jump (a list, a
    /// place), the rest by turning pages.
    fn reading(p: &mut Progress, pages: core::ops::RangeInclusive<u16>, day: Day) {
        for (i, page) in pages.enumerate() {
            p.arrive(page, i == 0);
            p.read(page, Some(day));
        }
    }

    /// Turn on to `page` and read it.
    fn turn_and_read(p: &mut Progress, page: u16, day: Day) -> Read {
        p.arrive(page, false);
        p.read(page, Some(day))
    }

    #[test]
    fn a_khatam_starts_with_al_fatiha_read_on_into_al_baqarah() {
        let mut p = Progress::default();
        reading(&mut p, 50..=50, D);
        assert_eq!(p.khatam, None, "no khatam yet: other reading");
        // Al-Fatiha alone, recited for itself, starts nothing.
        reading(&mut p, 1..=1, D);
        assert_eq!(p.khatam, None);
        // Read on into al-Baqarah: a khatam begins.
        assert_eq!(turn_and_read(&mut p, 2, D), Read::Khatam);
        assert_eq!(p.khatam, Some(Khatam { next: 3, started: Some(D), from_start: true }));
        for page in 3..=10 {
            turn_and_read(&mut p, page, D);
        }
        assert_eq!(p.khatam.unwrap().next, 11);
        // Review elsewhere leaves it where it is, but counts.
        reading(&mut p, 590..=590, D);
        assert_eq!(p.khatam.unwrap().next, 11);
        assert_eq!(p.on(D), DayCount { day: D, khatam: 9, other: 3 });
        assert_eq!(p.total, 12);
        // Going back a page to look again is not the khatam either.
        reading(&mut p, 10..=10, D);
        assert_eq!(p.on(D).other, 4);
        // Al-Baqarah from the surah list (no Al-Fatiha before it) starts nothing.
        let mut q = Progress::default();
        reading(&mut q, 2..=5, D);
        assert_eq!(q.khatam, None);
    }

    #[test]
    fn a_page_or_two_turned_past_still_continues_the_khatam() {
        let mut p = Progress::default();
        p.start_khatam(100, Some(D));
        p.arrive(100, true);
        assert!(!p.khatam.unwrap().from_start);
        // Page 100 turned past too quickly to count; 101 read.
        assert_eq!(turn_and_read(&mut p, 101, D), Read::Khatam);
        assert_eq!(p.khatam.unwrap().next, 102);
        p.arrive(102, false);
        p.arrive(103, false);
        assert_eq!(turn_and_read(&mut p, 104, D), Read::Khatam);
        assert_eq!(p.khatam.unwrap().next, 105);
        // Further on is reading somewhere else.
        assert_eq!(turn_and_read(&mut p, 108, D), Read::Other);
        assert_eq!(p.khatam.unwrap().next, 105);
    }

    #[test]
    fn al_kahf_on_a_friday_is_not_the_khatam_unless_the_khatam_is_there() {
        let mut p = Progress::default();
        p.start_khatam(291, Some(D));
        reading(&mut p, 291..=291, D);
        // Friday: al-Kahf (pages 293-304) from the surah list. Its first
        // page is two past the khatam, but it was reached by a jump.
        reading(&mut p, 293..=304, D + 1);
        assert_eq!(p.khatam.unwrap().next, 292, "the khatam stays where it was");
        assert_eq!(p.on(D + 1), DayCount { day: D + 1, khatam: 0, other: 12 });
        // Back to the khatam the next day, reading on carries it through.
        reading(&mut p, 292..=296, D + 2);
        assert_eq!(p.khatam.unwrap().next, 297);
        assert_eq!(p.on(D + 2).khatam, 5);
        // When the khatam has come to al-Kahf, reading it is the khatam's.
        let mut q = Progress::default();
        q.start_khatam(293, Some(D));
        reading(&mut q, 293..=304, D + 7);
        assert_eq!(q.khatam.unwrap().next, 305);
        assert_eq!(q.on(D + 7).khatam, 12);
        // Part way into al-Kahf: the pages before the khatam are review,
        // those from it on are the khatam's.
        let mut r = Progress::default();
        r.start_khatam(297, Some(D));
        reading(&mut r, 293..=304, D + 7);
        assert_eq!(r.khatam.unwrap().next, 305);
        assert_eq!(r.on(D + 7), DayCount { day: D + 7, khatam: 8, other: 4 });
    }

    #[test]
    fn the_last_page_completes_the_khatam() {
        let mut p = Progress::default();
        p.start_khatam(1, Some(D));
        p.move_khatam(603, Some(D + 30));
        assert_eq!(turn_and_read(&mut p, 603, D + 30), Read::Khatam);
        assert_eq!(turn_and_read(&mut p, 604, D + 31), Read::Completed);
        assert_eq!((p.khatam, p.completed, p.last_done), (None, 1, Some((D + 31, Some(32)))));
        assert!(!p.on_khatam);
        // The next one begins at Al-Fatiha, read on into al-Baqarah.
        reading(&mut p, 1..=2, D + 32);
        assert_eq!(p.khatam.unwrap().next, 3);
        // A khatam taken up part way has no length.
        let mut q = Progress::default();
        q.start_khatam(500, Some(D));
        reading(&mut q, 500..=603, D + 1);
        assert_eq!(turn_and_read(&mut q, 604, D + 2), Read::Completed);
        assert_eq!(q.last_done, Some((D + 2, None)));
    }

    #[test]
    fn starting_over_after_the_last_page_completes_the_khatam() {
        // The reader read page 604 and went back to Al-Fatiha without
        // turning on from it.
        let mut p = Progress::default();
        p.start_khatam(1, Some(D));
        p.move_khatam(604, None);
        reading(&mut p, 1..=1, D + 40);
        assert_eq!(p.completed, 0, "not on Al-Fatiha alone");
        assert_eq!(turn_and_read(&mut p, 2, D + 40), Read::Completed);
        assert_eq!(p.completed, 1);
        assert_eq!(p.khatam, Some(Khatam { next: 3, started: Some(D + 40), from_start: true }));
        assert_eq!(p.on(D + 40).khatam, 1, "page 2 is the new khatam's");
        // Not when more than the last page was left.
        let mut q = Progress::default();
        q.start_khatam(1, Some(D));
        q.move_khatam(590, None);
        reading(&mut q, 1..=2, D + 40);
        assert_eq!((q.completed, q.khatam.unwrap().next), (0, 590));
    }

    #[test]
    fn streaks_count_days_in_a_row_and_survive_until_a_day_is_missed() {
        let mut p = Progress::default();
        for d in 0..5 {
            p.read(300, Some(D + d));
        }
        assert_eq!((p.streak, p.best_streak), (5, 5));
        assert_eq!(p.streak_on(D + 4), 5);
        assert_eq!(p.streak_on(D + 5), 5, "still alive the next day");
        assert_eq!(p.streak_on(D + 6), 0, "a day missed");
        p.read(300, Some(D + 7));
        assert_eq!((p.streak, p.best_streak), (1, 5));
        // A clock put back a day changes nothing.
        p.read(300, Some(D + 6));
        assert_eq!((p.streak, p.streak_end), (1, D + 7));
    }

    #[test]
    fn pace_and_finish() {
        let mut p = Progress::default();
        p.start_khatam(1, Some(D));
        // 10 khatam pages a day for 4 days, plus a page of review.
        for d in 0..4 {
            let next = p.khatam.unwrap().next;
            reading(&mut p, next..=next + 9, D + d);
            reading(&mut p, 600..=600, D + d);
        }
        let k = p.khatam.unwrap();
        assert_eq!(k.done(), 40);
        // The next morning, nothing read yet: the pace is over the 4 days.
        let s = p.summary(Some(D + 4));
        assert_eq!(s.pace, Some(10.0));
        assert_eq!(s.pace_all, Some(11.0));
        // 564 pages left at 10 a day: 57 days, today the first of them.
        assert_eq!(s.finish(10.0, k.left()), Some(D + 4 + 56));
        assert_eq!(s.khatam_today(), Some(0));
        // Today's pages read: today is done, the rest from tomorrow.
        reading(&mut p, 41..=50, D + 4);
        let s = p.summary(Some(D + 4));
        assert_eq!(s.pace, Some(10.0));
        assert_eq!(s.finish(10.0, p.khatam.unwrap().left()), Some(D + 4 + 56));
        assert_eq!(s.khatam_today(), Some(10));
        assert_eq!(s.week.len(), 7);
        assert_eq!(s.week_pages(), (50, 4));
        assert_eq!((s.week_days(), s.streak), (5, 5));
        // No reading for a fortnight: no pace.
        let s = p.summary(Some(D + 25));
        assert_eq!((s.pace, s.streak), (None, 0));
        // Without the clock only the khatam and totals are known.
        let s = p.summary(None);
        assert!(s.week.is_empty() && s.pace.is_none() && s.khatam_today().is_none());
        assert_eq!(s.total, 54);
    }

    #[test]
    fn the_pace_only_counts_days_since_reading_began() {
        let mut p = Progress::default();
        p.start_khatam(1, Some(D));
        reading(&mut p, 1..=20, D);
        let s = p.summary(Some(D));
        assert_eq!(s.pace, Some(20.0), "one day of reading is one day, not a fortnight");
        assert_eq!(s.finish(20.0, p.khatam.unwrap().left()), Some(D + 30));
    }

    #[test]
    fn old_days_are_dropped() {
        let mut p = Progress::default();
        for d in 0..60 {
            p.read(10, Some(D + d));
        }
        assert_eq!(p.days.len(), DAYS_KEPT as usize);
        assert_eq!(p.days[0].day, D + 60 - DAYS_KEPT);
        assert_eq!(p.since, Some(D));
    }

    #[test]
    fn just_completed_lasts_a_week_or_until_the_next_khatam() {
        let mut p = Progress::default();
        p.start_khatam(604, None);
        p.read(604, Some(D));
        assert!(p.summary(Some(D + 7)).just_completed());
        assert!(!p.summary(Some(D + 8)).just_completed());
        reading(&mut p, 1..=2, D + 1);
        assert!(!p.summary(Some(D + 1)).just_completed());
    }

    #[test]
    fn state_lines_round_trip() {
        let mut p = Progress::default();
        p.start_khatam(1, Some(D));
        reading(&mut p, 1..=2, D);
        reading(&mut p, 400..=400, D + 1);
        p.completed = 2;
        p.last_done = Some((D - 40, Some(64)));
        p.goal = 10;
        p.arrive(3, true);
        assert!(p.on_khatam);
        let mut text = String::new();
        p.write(&mut text);
        let mut q = Progress::default();
        for line in text.lines() {
            let (k, v) = line.split_once('=').unwrap();
            assert!(q.read_key(k, v), "{k}");
        }
        assert_eq!(q, p);
        // Defaults for what does not parse.
        let mut r = Progress::default();
        r.read_key("khatam", "900,x,start");
        r.read_key("read_days", "1:2,x:1:1,5:1:0");
        r.read_key("streak", "3,10");
        r.read_key("goal", "9000");
        assert_eq!(r.khatam, None);
        assert_eq!(r.days, alloc::vec![DayCount { day: 5, khatam: 1, other: 0 }]);
        assert_eq!(r.streak, 0);
        assert_eq!(r.goal, PAGE_COUNT);
        assert!(!r.read_key("page", "3"));
    }

    #[test]
    fn juz_lookup() {
        assert_eq!(juz_of(1, &JUZ_FIRSTS), 1);
        assert_eq!(juz_of(21, &JUZ_FIRSTS), 1);
        assert_eq!(juz_of(22, &JUZ_FIRSTS), 2);
        assert_eq!(juz_of(604, &JUZ_FIRSTS), 30);
        assert_eq!(juz_pages(1, &JUZ_FIRSTS), (1, 21));
        assert_eq!(juz_pages(7, &JUZ_FIRSTS), (121, 141));
        assert_eq!(juz_pages(30, &JUZ_FIRSTS), (582, 604));
    }
}
