//! Memorization (hifz): which parts of the Quran are being learned, are
//! ready, or are memorized; when each was last reviewed; the words a
//! listener caught; and from that, what to do today.
//!
//! **Parts.** The unit of review is a [`Part`]: a whole surah when it is
//! three pages long or less (every surah of Juz Amma and Juz Tabarak),
//! else one page's ayat of it, as students learn the long surahs page by page (Al-Baqarah is 48
//! parts). The [`Catalog`] holds every part of the Quran, cut by the
//! pack's pages; a record is keyed by its part's surah and first ayah, so
//! it stays meaningful whatever the layout.
//!
//! **The set** is the surahs being memorized and the order they are
//! learned in ([`SETS`]): Juz Amma from An-Nas back, as most children
//! begin, or the whole Quran from Al-Baqarah on, and so on. Parts outside
//! it that are memorized (a juz known from before) are reviewed all the
//! same.
//!
//! **The day's work** follows the madrasa's three parts:
//!
//! - **sabaq**, the new lesson: ayat of the surah being learned, usually
//!   set in class ([`Lesson`]);
//! - **sabqi**, the recent parts: memorized lately, still fragile
//!   (level ≤ [`RECENT_LEVEL`]), reviewed often;
//! - **manzil**, the older parts, on a rotation: each comes back when its
//!   interval has passed, most overdue first, as many as the day's review
//!   budget (in pages) holds.
//!
//! Review spacing is a Leitner ladder ([`INTERVALS`]): a clean recitation
//! moves a part one rung up (reviewed less often), a shaky one keeps it
//! where it is, a forgotten one sends it back to the bottom. How long it
//! has gone unreviewed against its interval gives its [`Shade`], the four
//! tones the progress map draws it in: a part left alone fades.
//!
//! A part becomes **Ready** when the learner has practised all of it, and
//! **Memorized** only when a listener (a parent, the teacher) hears it and
//! stamps it, or when it is entered as known from before
//! ([`Hifz::add_known`]).
//!
//! Days are local calendar days ([`Day`], as in [`crate::progress`]); with
//! the clock not set, grades still move the ladder but nothing is dated.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use quran_pack::{PackIndex, SURAH_AYAHS};

pub use crate::progress::Day;

/// Days between reviews on each rung of the ladder.
pub const INTERVALS: [i32; 7] = [1, 2, 4, 7, 14, 30, 60];
/// The top rung.
pub const MAX_LEVEL: u8 = (INTERVALS.len() - 1) as u8;
/// Rungs up to this one count as recent (sabqi) rather than old (manzil).
pub const RECENT_LEVEL: u8 = 2;
/// Words kept per part from listening sessions (most recent last).
pub const WEAK_KEPT: usize = 24;
/// Days with hifz work kept: the week shown and slack.
pub const DAYS_KEPT: i32 = 35;
/// Rewards kept.
pub const REWARDS_KEPT: usize = 8;
/// More mistakes than this send the part back to the bottom rung.
pub const SHAKY_MISTAKES: usize = 2;
/// A surah longer than this many pages is learned and reviewed page by
/// page (its length, not the pages it touches: a short surah from the foot
/// of one page to the head of the next stays whole).
pub const WHOLE_PAGES: f32 = 3.0;
/// Review a day offered, in quarter pages.
pub const BUDGETS: [u16; 9] = [2, 4, 6, 8, 12, 20, 40, 80, 160];
/// The review a day to begin with: two pages (about 50 ayat of Juz Amma).
pub const DEFAULT_BUDGET: u16 = 8;

/// How many parts ahead a near goal offers to reach (see
/// [`Hifz::stretches`]).
pub const STRETCH_PARTS: [usize; 5] = [1, 2, 3, 5, 10];

/// Juz Amma: An-Naba (78) to An-Nas (114).
pub const JUZ_AMMA: (u8, u8) = (78, 114);

/// The sets to choose from: surahs `first..=last`, learned from the last
/// back (`downward`) or from the first on, and what to call it.
pub const SETS: [(u8, u8, bool, &str); 5] = [
    (78, 114, true, "Juz Amma, from An-Nas"),
    (78, 114, false, "Juz Amma, from An-Naba"),
    (67, 114, true, "Juz 29-30, from An-Nas"),
    (1, 114, false, "The Quran, from Al-Baqarah"),
    (1, 114, true, "The Quran, from An-Nas"),
];

/// Where each juz begins (surah, ayah), Hafs.
pub const JUZ_STARTS: [(u8, u16); 30] = [
    (1, 1),
    (2, 142),
    (2, 253),
    (3, 93),
    (4, 24),
    (4, 148),
    (5, 82),
    (6, 111),
    (7, 88),
    (8, 41),
    (9, 93),
    (11, 6),
    (12, 53),
    (15, 1),
    (17, 1),
    (18, 75),
    (21, 1),
    (23, 1),
    (25, 21),
    (27, 56),
    (29, 46),
    (33, 31),
    (36, 28),
    (39, 32),
    (41, 47),
    (46, 1),
    (51, 31),
    (58, 1),
    (67, 1),
    (78, 1),
];

/// Ayat in surah `s` (1..=114; 0 outside).
pub fn ayah_count(s: u8) -> u16 {
    s.checked_sub(1).and_then(|i| SURAH_AYAHS.get(i as usize)).copied().unwrap_or(0)
}

/// Global 0-based index of ayah `a` of surah `s`.
pub fn global(s: u8, a: u16) -> u16 {
    SURAH_AYAHS[..(s.clamp(1, 114) - 1) as usize].iter().sum::<u16>() + a.max(1) - 1
}

/// The juz (1..=30) ayah `a` of surah `s` is in.
pub fn juz_of(s: u8, a: u16) -> u8 {
    JUZ_STARTS.iter().rposition(|&(js, ja)| (js, ja) <= (s, a)).map_or(1, |i| i as u8 + 1)
}

/// What a part is known by: its surah and first ayah.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PartKey {
    pub surah: u8,
    pub from: u16,
}

/// A part of the Quran reviewed as one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub surah: u8,
    /// Its ayat, `from..=to`.
    pub from: u16,
    pub to: u16,
    /// Its first page (0 when the pack does not say).
    pub page: u16,
    pub juz: u8,
    /// Its length in pages: a page part is about 1, a short surah its share
    /// of the pages it is on.
    pub size: f32,
}

impl Part {
    /// What the part is known by.
    pub fn key(&self) -> PartKey {
        PartKey { surah: self.surah, from: self.from }
    }

    /// Ayat in the part.
    pub fn ayat(&self) -> u16 {
        self.to - self.from + 1
    }

    /// The whole surah.
    pub fn whole(&self) -> bool {
        self.from == 1 && self.to == ayah_count(self.surah)
    }
}

/// Every part of the Quran, in mushaf order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    pub parts: Vec<Part>,
    /// Surah `s` has a page for every ayah (`paged[s - 1]`): its parts are
    /// the pack's. A pack built for some pages only (the test pack) leaves
    /// the other surahs whole and unpaged.
    pub paged: Vec<bool>,
}

impl Catalog {
    /// Cut the Quran into parts by `page_of` (the page of a global ayah
    /// index; 0 when unknown, which keeps every surah whole).
    pub fn build(page_of: impl Fn(u16) -> u16) -> Catalog {
        let pages: Vec<u16> = (0..6236u16).map(&page_of).collect();
        let mut per_page = alloc::vec![0u16; 606];
        for &p in &pages {
            if let Some(n) = per_page.get_mut(p as usize) {
                *n += 1;
            }
        }
        let share = |g: u16| -> f32 {
            let p = pages[g as usize];
            match per_page.get(p as usize) {
                Some(&n) if p > 0 && n > 0 => 1.0 / n as f32,
                // Unknown pages: about 15 ayat a page.
                _ => 1.0 / 15.0,
            }
        };
        let mut parts = Vec::new();
        let mut paged = Vec::with_capacity(114);
        let mut g0 = 0u16;
        for s in 1..=114u8 {
            let n = ayah_count(s);
            let known = (0..n).all(|a| pages[(g0 + a) as usize] > 0);
            paged.push(known);
            let length: f32 = (1..=n).map(|a| share(g0 + a - 1)).sum();
            // Cut only where every page is known: a surah half in the pack
            // would be cut at the pages it has and lumped after them.
            let split = known && length > WHOLE_PAGES;
            let mut from = 1u16;
            for a in 1..=n {
                let end = a == n || (split && pages[(g0 + a) as usize] != pages[(g0 + a - 1) as usize]);
                if end {
                    let size = (from..=a).map(|x| share(g0 + x - 1)).sum();
                    parts.push(Part { surah: s, from, to: a, page: pages[(g0 + from - 1) as usize], juz: juz_of(s, from), size });
                    from = a + 1;
                }
            }
            g0 += n;
        }
        Catalog { parts, paged }
    }

    /// Surah `s`'s parts follow the pack's pages (it has them all).
    pub fn is_paged(&self, s: u8) -> bool {
        s.checked_sub(1).and_then(|i| self.paged.get(i as usize)).copied().unwrap_or(false)
    }

    /// The pack's pages cut the parts.
    pub fn from_pack(idx: &PackIndex<'_>) -> Catalog {
        Self::build(|g| idx.ayah_idx(g).map(|a| a.page).unwrap_or(0))
    }

    /// The part `key` names, if the catalog has it.
    pub fn find(&self, key: PartKey) -> Option<&Part> {
        self.parts.binary_search_by_key(&key, Part::key).ok().map(|i| &self.parts[i])
    }

    /// The part holding ayah `a` of surah `s`.
    pub fn containing(&self, s: u8, a: u16) -> Option<&Part> {
        let i = self.parts.partition_point(|p| (p.surah, p.from) <= (s, a));
        self.parts.get(i.checked_sub(1)?).filter(|p| p.surah == s && a <= p.to)
    }

    /// Surah `s`'s parts, in order.
    pub fn of_surah(&self, s: u8) -> impl Iterator<Item = &Part> + '_ {
        self.parts.iter().filter(move |p| p.surah == s)
    }

    /// The size in pages of a record's part (its ayat at about 15 a page
    /// when the catalog does not have it).
    /// The size of the record `key..=to`: its catalog part's when it is
    /// one (same first and last ayah), else by its own ayat (a record kept
    /// for a surah the pack has not every page of).
    fn size(&self, key: PartKey, to: u16) -> f32 {
        self.find(key).filter(|p| p.to == to).map_or((to - key.from + 1) as f32 / 15.0, |p| p.size)
    }
}

/// Where a part stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Stage {
    /// Not started.
    #[default]
    New,
    /// Being learned: up to ayah [`Entry::learned`] so far.
    Learning,
    /// Practised in full by the learner, waiting for a listener's stamp.
    Ready,
    /// Heard and stamped by a listener, or known from before.
    Memorized,
}

impl Stage {
    /// The stage as the state file writes it.
    fn key(self) -> &'static str {
        match self {
            Stage::New => "new",
            Stage::Learning => "learning",
            Stage::Ready => "ready",
            Stage::Memorized => "memorized",
        }
    }

    /// A stage from the state file.
    fn parse(s: &str) -> Option<Stage> {
        Some(match s {
            "new" => Stage::New,
            "learning" => Stage::Learning,
            "ready" => Stage::Ready,
            "memorized" => Stage::Memorized,
            _ => return None,
        })
    }

    /// In the review rotation: practised in full.
    pub fn reviewed(self) -> bool {
        matches!(self, Stage::Ready | Stage::Memorized)
    }
}

/// A word of a surah: its ayah and its place in the ayah (both 1-based,
/// as the pack numbers words).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WordRef {
    pub ayah: u16,
    pub word: u16,
}

/// One part's record.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Entry {
    pub key: PartKey,
    /// The part's last ayah.
    pub to: u16,
    pub stage: Stage,
    /// The last ayah of the part learned so far (`to` once Ready).
    pub learned: u16,
    /// Rung of the review ladder, 0..=[`MAX_LEVEL`].
    pub level: u8,
    /// The last review, when the clock was set.
    pub last: Option<Day>,
    /// The day a listener stamped it.
    pub stamped: Option<Day>,
    /// Words a listener caught, most recent last.
    pub weak: Vec<WordRef>,
}

impl Entry {
    /// A fresh record for part `p`: new, nothing learned.
    fn new(p: &Part) -> Self {
        Entry { key: p.key(), to: p.to, learned: p.from - 1, ..Entry::default() }
    }

    /// Days between reviews on its rung.
    pub fn interval(&self) -> i32 {
        INTERVALS[self.level.min(MAX_LEVEL) as usize]
    }

    /// How overdue it is: days since the last review over the interval
    /// (1.0 = due today). Never reviewed: as overdue as can be.
    pub fn overdue(&self, today: Day) -> f32 {
        match self.last {
            Some(l) => (today - l).max(0) as f32 / self.interval() as f32,
            None => f32::MAX,
        }
    }

    /// Up for review today (and not reviewed today already).
    pub fn due(&self, today: Day) -> bool {
        self.stage.reviewed() && self.last != Some(today) && self.overdue(today) >= 1.0
    }

    /// How fresh it is, for the map; None while not yet in the rotation.
    pub fn shade(&self, today: Option<Day>) -> Option<Shade> {
        if !self.stage.reviewed() {
            return None;
        }
        let Some(today) = today else { return Some(Shade::Fresh) };
        let o = self.overdue(today);
        Some(if o <= 0.5 {
            Shade::Fresh
        } else if o <= 1.0 {
            Shade::Good
        } else if o <= 2.0 {
            Shade::Due
        } else {
            Shade::Faded
        })
    }

    /// Keep `words` as words to watch: each once, most recent last, at most
    /// [`WEAK_KEPT`].
    fn note_weak(&mut self, words: &[WordRef]) {
        for w in words {
            self.weak.retain(|x| x != w);
            self.weak.push(*w);
        }
        let n = self.weak.len();
        if n > WEAK_KEPT {
            self.weak.drain(..n - WEAK_KEPT);
        }
    }
}

/// How fresh a part in the rotation is: the map's four tones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shade {
    /// Reviewed within half its interval: black.
    Fresh,
    /// Within its interval: dark gray.
    Good,
    /// Up to twice its interval: an outline.
    Due,
    /// Longer: a thin outline.
    Faded,
}

/// How a review went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grade {
    /// No mistakes: one rung up.
    Good,
    /// A slip or two: the same rung.
    Shaky,
    /// Needed help: back to the bottom.
    Forgot,
}

impl Grade {
    /// The grade a listening session with `mistakes` caught words earns.
    pub fn from_mistakes(mistakes: usize) -> Grade {
        match mistakes {
            0 => Grade::Good,
            n if n <= SHAKY_MISTAKES => Grade::Shaky,
            _ => Grade::Forgot,
        }
    }
}

/// The new lesson (sabaq): ayat `from..=to` of `surah`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lesson {
    pub surah: u8,
    pub from: u16,
    pub to: u16,
    /// The day it was set.
    pub set: Option<Day>,
}

/// A reward for memorizing `at` parts of the set, set by a parent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reward {
    pub at: u16,
    pub text: String,
}

/// What to do today.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Plan {
    /// Sabaq: the lesson, while not yet learned.
    pub lesson: Option<Lesson>,
    /// Sabqi: recent parts due today.
    pub recent: Vec<PartKey>,
    /// Manzil: older parts due today, within the budget.
    pub old: Vec<PartKey>,
    /// Parts reviewed today already.
    pub done: Vec<PartKey>,
    /// Pages of review on the plan.
    pub pages: f32,
}

impl Plan {
    /// Every review on the plan, recent first.
    pub fn reviews(&self) -> impl Iterator<Item = PartKey> + '_ {
        self.recent.iter().chain(self.old.iter()).copied()
    }

    /// Nothing left to do today.
    pub fn complete(&self) -> bool {
        self.lesson.is_none() && self.recent.is_empty() && self.old.is_empty()
    }
}

/// How the goal stands on a day, in pages of the set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GoalStatus {
    /// Pages of the set memorized, and in the whole set.
    pub done: f32,
    pub total: f32,
    /// Pages that should be memorized by today to finish on time.
    pub expected: f32,
    /// Days to the goal (negative once it has passed).
    pub days_left: i32,
    /// Pages a week needed from today to finish on time.
    pub per_week: f32,
}

impl GoalStatus {
    /// `done` of `total` pages on `today`, against an even pace from
    /// `start` to `end`.
    fn even(done: f32, total: f32, start: Day, end: Day, today: Day) -> GoalStatus {
        let span = (end - start).max(1);
        let gone = (today - start).clamp(0, span);
        let expected = total * gone as f32 / span as f32;
        let days_left = end - today;
        let left = (total - done).max(0.0);
        let per_week = if days_left > 0 { left * 7.0 / days_left as f32 } else { left };
        GoalStatus { done, total, expected, days_left, per_week }
    }

    /// Pages ahead of the even pace (negative: behind).
    pub fn ahead(&self) -> f32 {
        self.done - self.expected
    }
}

/// A near goal: a stretch of the learning order (its parts from `from`
/// to `to`) memorized between two days. "Up to Al-Fil by the 27th", where
/// [`Hifz::goal`] is the whole set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub start: Day,
    pub end: Day,
    pub from: PartKey,
    pub to: PartKey,
}

/// A stretch of the learning order a near goal can cover, from the first
/// part not yet memorized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stretch {
    pub from: PartKey,
    pub to: PartKey,
    /// Parts in it still to memorize, and their pages.
    pub parts: u16,
    pub pages: f32,
}

/// How the near goal stands on a day.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TargetStatus {
    /// Parts of the stretch memorized, and in it.
    pub parts: u16,
    pub of: u16,
    /// The same in pages, against an even pace.
    pub pace: GoalStatus,
}

impl TargetStatus {
    /// Every part of the stretch is memorized.
    pub fn reached(&self) -> bool {
        self.parts >= self.of
    }
}

/// How much of the set is memorized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tally {
    /// Parts memorized, and in the set.
    pub parts: u16,
    pub of: u16,
    /// Pages memorized, ayat memorized.
    pub pages: f32,
    pub ayat: u32,
}

/// Everything about memorization that survives a restart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hifz {
    /// The set: surahs `first..=last`.
    pub first: u8,
    pub last: u8,
    /// Learned from the last surah back (An-Nas first), as most children
    /// learn Juz Amma; else from the first.
    pub downward: bool,
    /// Parts with any record, by key.
    pub entries: Vec<Entry>,
    pub lesson: Option<Lesson>,
    /// Review a day (sabqi and manzil together), in quarter pages.
    pub budget: u16,
    /// The goal: the whole set memorized between these days.
    pub goal: Option<(Day, Day)>,
    /// The near goal: a stretch of the set by a day.
    pub target: Option<Target>,
    /// Days with hifz work, oldest first, the last [`DAYS_KEPT`].
    pub days: Vec<Day>,
    /// Days of work a week the learner aims for (a forgiving streak).
    pub week_target: u8,
    pub rewards: Vec<Reward>,
    /// The learner's name, for the certificate.
    pub name: String,
    /// The day's reviews are heard by a listener (a parent, a teacher) who
    /// taps the words that slip; else the learner checks them alone.
    pub listener: bool,
    /// The setup guide has been through (or left): Memorize opens on its
    /// own screen, not the guide.
    pub setup: bool,
    /// Parts that became ready on `readied_on` by learning (the lesson's
    /// last ayah, or "ready to be heard"): dated so their first review
    /// comes tomorrow, but not review work, so they leave the day's review
    /// budget alone. A review of one that day takes it off.
    pub readied: Vec<PartKey>,
    pub readied_on: Option<Day>,
    /// The last day a part past the recent rungs (an old one) was
    /// reviewed: until then the day's plan keeps its one old review even
    /// when recent ones have used the budget.
    pub old_reviewed_on: Option<Day>,
}

impl Default for Hifz {
    /// Juz Amma from An-Nas, two pages of review a day, five days a week.
    fn default() -> Self {
        Hifz {
            first: JUZ_AMMA.0,
            last: JUZ_AMMA.1,
            downward: true,
            entries: Vec::new(),
            lesson: None,
            budget: DEFAULT_BUDGET,
            goal: None,
            target: None,
            days: Vec::new(),
            week_target: 5,
            rewards: Vec::new(),
            name: String::new(),
            listener: false,
            setup: false,
            readied: Vec::new(),
            readied_on: None,
            old_reviewed_on: None,
        }
    }
}

impl Hifz {
    /// The set's surahs in learning order.
    pub fn surahs(&self) -> impl Iterator<Item = u8> + '_ {
        let (a, b) = (self.first, self.last.max(self.first));
        let down = self.downward;
        (0..=(b - a)).map(move |i| if down { b - i } else { a + i })
    }

    /// The set's parts in learning order: surah by surah in the set's
    /// order, each surah's pages from its start.
    pub fn order<'a>(&self, cat: &'a Catalog) -> Vec<&'a Part> {
        self.surahs().flat_map(|s| cat.of_surah(s)).collect()
    }

    /// Which of [`SETS`] this is, if one.
    pub fn set_index(&self) -> Option<usize> {
        SETS.iter().position(|&(a, b, d, _)| (a, b, d) == (self.first, self.last, self.downward))
    }

    /// `p`'s record (a fresh one when it has none).
    pub fn entry_of(&self, p: &Part) -> Entry {
        self.record(p.key()).cloned().unwrap_or_else(|| Entry::new(p))
    }

    /// The record for `key`, if there is one.
    pub fn record(&self, key: PartKey) -> Option<&Entry> {
        self.entries.binary_search_by_key(&key, |e| e.key).ok().map(|i| &self.entries[i])
    }

    /// `p`'s record, made (in key order) when it has none.
    fn entry_mut(&mut self, p: &Part) -> &mut Entry {
        let i = match self.entries.binary_search_by_key(&p.key(), |e| e.key) {
            Ok(i) => i,
            Err(i) => {
                self.entries.insert(i, Entry::new(p));
                i
            }
        };
        &mut self.entries[i]
    }

    /// How much of the set is memorized.
    pub fn tally(&self, cat: &Catalog) -> Tally {
        let order = self.order(cat);
        let mut t = Tally { parts: 0, of: order.len() as u16, pages: 0.0, ayat: 0 };
        for p in order {
            if self.memorized(p) {
                t.parts += 1;
                t.pages += p.size;
                t.ayat += p.ayat() as u32;
            }
        }
        t
    }

    /// The set's parts are all whole surahs (so "surahs" names them).
    pub fn by_surah(&self, cat: &Catalog) -> bool {
        self.order(cat).iter().all(|p| p.whole())
    }

    /// The next part to learn: the lesson's, else the first in order not
    /// yet learned.
    pub fn next_new<'a>(&self, cat: &'a Catalog) -> Option<&'a Part> {
        if let Some(l) = self.lesson {
            return cat.containing(l.surah, l.from);
        }
        // A short record (kept from a pack with other pages) leaves the rest
        // of the part to learn.
        self.order(cat).into_iter().find(|p| !self.record(p.key()).is_some_and(|e| e.stage.reviewed() && e.to == p.to))
    }

    /// Note `today` as a day with work (a lesson practised, part of a
    /// surah recited) without grading anything.
    pub fn worked(&mut self, today: Option<Day>) {
        let Some(d) = today else { return };
        if let Err(i) = self.days.binary_search(&d) {
            self.days.insert(i, d);
        }
        let keep_from = d - (DAYS_KEPT - 1);
        self.days.retain(|&x| x >= keep_from);
    }

    /// Set the lesson (from class): ayat `from..=to` of surah `s`, whose
    /// parts become the ones being learned.
    pub fn set_lesson(&mut self, cat: &Catalog, s: u8, from: u16, to: u16, today: Option<Day>) {
        let n = ayah_count(s);
        if n == 0 {
            return;
        }
        let from = from.clamp(1, n);
        let to = to.clamp(from, n);
        self.lesson = Some(Lesson { surah: s, from, to, set: today });
        for p in cat.of_surah(s).filter(|p| p.to >= from && p.from <= to) {
            let e = self.entry_mut(p);
            if e.stage == Stage::New {
                e.stage = Stage::Learning;
            }
        }
    }

    /// The learner has the lesson by heart: its ayat count as learned, and
    /// each part learned to its end becomes Ready.
    pub fn lesson_learned(&mut self, cat: &Catalog, today: Option<Day>) {
        let Some(l) = self.lesson.take() else { return };
        self.worked(today);
        for p in cat.of_surah(l.surah).filter(|p| p.to >= l.from && p.from <= l.to) {
            let e = self.entry_mut(p);
            if e.stage == Stage::New {
                e.stage = Stage::Learning;
            }
            // A short record (kept from a pack with other pages) that the
            // lesson goes past grows to the part, which is then still being
            // learned: what it held stays learned, and the part is Ready
            // only once learned to its end.
            if e.to < p.to && l.to > e.to {
                if e.stage.reviewed() {
                    e.learned = e.learned.max(e.to);
                    e.stage = Stage::Learning;
                }
                e.to = p.to;
            }
            // The learned prefix grows only when the lesson continues it:
            // a lesson that skips ayat leaves them, and the part, to come.
            if l.from <= e.learned.max(p.from - 1) + 1 {
                e.learned = e.learned.max(l.to.min(p.to));
            }
            if e.learned >= p.to && e.stage == Stage::Learning {
                e.stage = Stage::Ready;
                e.level = 0;
                e.last = today;
                self.note_readied(p.key(), today);
            }
        }
    }

    /// `key` became ready on `today` by learning (see [`Hifz::readied`]).
    fn note_readied(&mut self, key: PartKey, today: Option<Day>) {
        let Some(t) = today else { return };
        if self.readied_on != Some(t) {
            self.readied.clear();
            self.readied_on = Some(t);
        }
        if !self.readied.contains(&key) {
            self.readied.push(key);
        }
    }

    /// `key` was reviewed: from now on today's date on it is review work.
    fn note_reviewed(&mut self, key: PartKey) {
        self.readied.retain(|&k| k != key);
    }

    /// `e` was dated today by learning only, not by a review.
    fn readied_today(&self, e: &Entry, today: Day) -> bool {
        self.readied_on == Some(today) && self.readied.contains(&e.key)
    }

    /// The learner practised the whole of `p` and says it is ready to be
    /// heard.
    pub fn mark_ready(&mut self, p: &Part, today: Option<Day>) {
        self.worked(today);
        if self.lesson.is_some_and(|l| l.surah == p.surah && l.from >= p.from && l.to <= p.to) {
            self.lesson = None;
        }
        let e = self.entry_mut(p);
        // A short record (kept from a pack with other pages) grows to the
        // whole part the learner practised.
        if matches!(e.stage, Stage::New | Stage::Learning) || e.to < p.to {
            e.stage = Stage::Ready;
            e.to = p.to;
            e.learned = p.to;
            e.level = 0;
            e.last = today;
            self.note_readied(p.key(), today);
        }
    }

    /// A review of the part `key` (the learner's own, with the text hidden).
    /// Without the clock the ladder still moves, and the last dated review
    /// stays: the part keeps its spacing for when the clock is set.
    pub fn review(&mut self, key: PartKey, grade: Grade, today: Option<Day>) {
        self.worked(today);
        let Ok(i) = self.entries.binary_search_by_key(&key, |e| e.key) else { return };
        if !self.entries[i].stage.reviewed() {
            return;
        }
        self.note_reviewed(key);
        if self.entries[i].level > RECENT_LEVEL && today.is_some() {
            self.old_reviewed_on = today;
        }
        let e = &mut self.entries[i];
        e.level = match grade {
            Grade::Good => (e.level + 1).min(MAX_LEVEL),
            Grade::Shaky => e.level,
            Grade::Forgot => 0,
        };
        e.last = today.or(e.last);
    }

    /// `key` was recited in a prayer today: it counts as fresh, without
    /// moving up the ladder (nobody checked it). Without the clock nothing
    /// changes but the record of work.
    pub fn prayed(&mut self, key: PartKey, today: Option<Day>) {
        self.worked(today);
        if let Ok(i) = self.entries.binary_search_by_key(&key, |e| e.key) {
            if self.entries[i].stage.reviewed() {
                self.entries[i].last = today.or(self.entries[i].last);
                self.note_reviewed(key);
                if self.entries[i].level > RECENT_LEVEL && today.is_some() {
                    self.old_reviewed_on = today;
                }
            }
        }
    }

    /// A listener heard `p` and caught `mistakes`; `stamp` makes it
    /// Memorized. The mistakes grade it as a review too.
    pub fn listened(&mut self, p: &Part, mistakes: &[WordRef], stamp: bool, today: Option<Day>) {
        self.worked(today);
        let grade = Grade::from_mistakes(mistakes.len());
        if stamp && self.lesson.is_some_and(|l| l.surah == p.surah && l.from >= p.from && l.to <= p.to) {
            self.lesson = None;
        }
        let e = self.entry_mut(p);
        e.note_weak(mistakes);
        if stamp {
            // A stamp on an old part is that part's review: it meets the
            // day's old review as a graded one would.
            if e.stage.reviewed() && e.level > RECENT_LEVEL && today.is_some() {
                self.old_reviewed_on = today;
            }
            let e = self.entry_mut(p);
            e.stage = Stage::Memorized;
            e.to = p.to;
            e.learned = p.to;
            e.stamped = today.or(e.stamped);
            e.level = e.level.max(1);
            e.last = today.or(e.last);
            self.note_reviewed(p.key());
        } else if e.stage.reviewed() {
            self.review(p.key(), grade, today);
        }
    }

    /// Parts memorized before (whole juz a learner already knows): they go
    /// into the rotation memorized, their first reviews spread over the
    /// coming days rather than all due at once. The rung is the shortest
    /// whose interval holds them at the review budget, so a day's share of
    /// them fits it.
    pub fn add_known(&mut self, parts: &[&Part], today: Option<Day>) {
        let fresh: Vec<&Part> = parts.iter().copied().filter(|p| !self.memorized(p)).collect();
        if fresh.is_empty() {
            return;
        }
        let pages: f32 = fresh.iter().map(|p| p.size).sum();
        let per_day = (self.budget as f32 / 4.0).max(0.5);
        let days = libm::ceilf(pages / per_day) as i32;
        // Never a recent rung: what is known from before is manzil.
        let level = (INTERVALS.iter().position(|&d| d >= days).unwrap_or(MAX_LEVEL as usize) as u8).clamp(RECENT_LEVEL + 1, MAX_LEVEL);
        let interval = INTERVALS[level as usize];
        let n = fresh.len() as i32;
        for (i, p) in fresh.into_iter().enumerate() {
            // The i-th comes due on day 1 + i * (interval - 1) / n.
            let due_in = 1 + (i as i32 * (interval - 1)) / n.max(1);
            let e = self.entry_mut(p);
            e.stage = Stage::Memorized;
            e.to = p.to;  // the whole part, though a short record had its key
            e.learned = p.to;
            e.level = level;
            e.last = today.map(|t| t + due_in - interval);
        }
    }

    /// Fit the records to `cat`'s parts. A record that is not one of its
    /// parts (the first build kept a record per surah; a pack laid out on
    /// other pages cuts the pages elsewhere) is spread over the parts it
    /// covers, each taking what the record says of its own ayat:
    ///
    /// - a part the record covers whole takes its stage and review dates
    ///   when it was memorized or ready (it was, all of it); while it was
    ///   being learned, the part is ready once the record's learning
    ///   reaches its end, else learning as far as it got;
    /// - a part it covers only in part is learning that far, when the
    ///   record reaches its first ayah (else it stays new, but for the
    ///   first part of a surah begun and not yet learned into);
    /// - a part that has a record of its own keeps it.
    ///
    /// Words to watch go with the ayah they are in. A surah the pack has
    /// not every page of is left as it is: its records wait for a pack that
    /// can fit them. Returns true when anything changed (the state should
    /// be saved).
    pub fn fit(&mut self, cat: &Catalog) -> bool {
        let fits = |e: &Entry| cat.find(e.key).is_some_and(|p| p.to == e.to);
        let stray: Vec<Entry> = self.entries.iter().filter(|e| cat.is_paged(e.key.surah) && !fits(e)).cloned().collect();
        if stray.is_empty() {
            return false;
        }
        self.entries.retain(|e| !cat.is_paged(e.key.surah) || fits(e));
        // Every part a stray record touches, once, unless it kept a record
        // of its own; each is made from all the stray records over it.
        let mut parts: Vec<&Part> = Vec::new();
        for old in &stray {
            for p in cat.of_surah(old.key.surah).filter(|p| p.to >= old.key.from && p.from <= old.to) {
                if self.record(p.key()).is_none() && !parts.iter().any(|q| q.key() == p.key()) {
                    parts.push(p);
                }
            }
        }
        for p in parts {
            let mut olds: Vec<&Entry> =
                stray.iter().filter(|o| o.key.surah == p.key().surah && o.to >= p.from && o.key.from <= p.to).collect();
            olds.sort_by_key(|o| o.key.from);
            // How far the records reach into the part from its start,
            // without a gap: each its learning, or the whole of it when it
            // was learned in full.
            let mut reached = p.from - 1;
            for o in &olds {
                let r = if o.stage.reviewed() { o.to } else { o.learned };
                if o.key.from <= reached + 1 && r > reached {
                    reached = r;
                }
            }
            let reached = reached.min(p.to);
            let mut e = Entry::new(p);
            for o in &olds {
                let words: Vec<WordRef> = o.weak.iter().copied().filter(|w| (p.from..=p.to).contains(&w.ayah)).collect();
                e.note_weak(&words);
            }
            let last = olds.iter().filter_map(|o| o.last).min();
            let weakest = olds.iter().min_by_key(|o| o.level).expect("a part has a record over it");
            if reached >= p.to && olds.iter().all(|o| o.stage == Stage::Memorized) {
                // Memorized in full: as the weakest of its records.
                e.stage = Stage::Memorized;
                e.learned = p.to;
                e.level = weakest.level;
                e.last = last;
                e.stamped = weakest.stamped;
            } else if reached >= p.to {
                // Learned in full, but some of it only ready: ready, at the
                // level of its weakest record when all of it was reviewed.
                e.stage = Stage::Ready;
                e.learned = p.to;
                if olds.iter().all(|o| o.stage.reviewed()) {
                    e.level = weakest.level;
                }
                e.last = last;
            } else if reached >= p.from {
                e.stage = Stage::Learning;
                e.learned = reached;
            } else if olds.iter().any(|o| o.stage != Stage::New && o.key.from == p.from) {
                // Begun, nothing learned yet: the first part is the one
                // being learned.
                e.stage = Stage::Learning;
            } else {
                continue;
            }
            let i = self.entries.binary_search_by_key(&e.key, |x| x.key).unwrap_or_else(|i| i);
            self.entries.insert(i, e);
        }
        true
    }

    /// Forget `key`'s record (a mistake, or starting over), and the lesson
    /// when it is in that part: a lesson on another page of the same long
    /// surah stays.
    pub fn reset(&mut self, key: PartKey) {
        let to = self.record(key).map_or(key.from, |e| e.to);
        self.entries.retain(|e| e.key != key);
        if self.lesson.is_some_and(|l| l.surah == key.surah && l.from <= to && l.to >= key.from) {
            self.lesson = None;
        }
    }

    /// What to do on `today`.
    pub fn plan(&self, cat: &Catalog, today: Option<Day>) -> Plan {
        let mut p = Plan { lesson: self.lesson, ..Plan::default() };
        let Some(t) = today else {
            return p;
        };
        // Every part in the rotation, the set's or not.
        let mut due: Vec<(f32, &Entry)> = Vec::new();
        for e in &self.entries {
            if e.stage.reviewed() && e.last == Some(t) {
                // Ready today by learning: no review to show or to count.
                if !self.readied_today(e, t) {
                    p.done.push(e.key);
                }
            } else if e.due(t) && cat.find(e.key).is_some_and(|p| p.to == e.to) {
                // Only a record that is a whole part of this catalog can be
                // opened and graded: one kept from a pack with other pages
                // waits for such a pack, and takes none of the budget.
                due.push((e.overdue(t), e));
            }
        }
        // Most overdue first; ties in mushaf order (stable sort).
        due.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(core::cmp::Ordering::Equal));
        // What was reviewed today comes off the day's review: once the
        // day's share is done the plan is empty, whatever else is overdue.
        let spent: f32 = self.entries.iter().filter(|e| p.done.contains(&e.key)).map(|e| cat.size(e.key, e.to)).sum();
        // The day's one old review (the most overdue part past the recent
        // rungs) is owed whatever the budget: a long part must come up some
        // day even when it is longer than the budget. It stays owed, though
        // recent reviews done first used the budget, until an old part is
        // reviewed today; with no old part due, nothing is owed.
        let owed = if self.old_reviewed_on == Some(t) { None } else { due.iter().map(|(_, e)| *e).find(|e| e.level > RECENT_LEVEL) };
        let mut budget = self.budget as f32 / 4.0 - spent;
        if spent > 0.0 && budget <= 0.01 && owed.is_none() {
            return p;
        }
        let recent_room = spent == 0.0 || budget > 0.01;
        for (_, e) in due.iter().filter(|(_, e)| recent_room && e.level <= RECENT_LEVEL).take(2) {
            p.recent.push(e.key);
            let size = cat.size(e.key, e.to);
            budget -= size;
            p.pages += size;
        }
        if let Some(e) = owed {
            p.old.push(e.key);
            let size = cat.size(e.key, e.to);
            budget -= size;
            p.pages += size;
        }
        // Then, most overdue first, whatever else the budget holds.
        let owed_key = owed.map(|e| e.key);
        let rest: Vec<&Entry> = due.iter().map(|(_, e)| *e).filter(|e| !p.recent.contains(&e.key) && Some(e.key) != owed_key).collect();
        for e in rest {
            if budget <= 0.01 {
                break;
            }
            let size = cat.size(e.key, e.to);
            if budget - size < -0.01 {
                break;
            }
            p.old.push(e.key);
            budget -= size;
            p.pages += size;
        }
        p
    }

    /// Days with hifz work in the week ending `today` (oldest first).
    pub fn week(&self, today: Day) -> [bool; 7] {
        let mut w = [false; 7];
        for (i, slot) in w.iter_mut().enumerate() {
            *slot = self.days.binary_search(&(today - 6 + i as Day)).is_ok();
        }
        w
    }

    /// How the goal stands on `today`.
    pub fn goal_status(&self, cat: &Catalog, today: Day) -> Option<GoalStatus> {
        let (start, end) = self.goal?;
        let total: f32 = self.order(cat).iter().map(|p| p.size).sum();
        Some(GoalStatus::even(self.tally(cat).pages, total, start, end, today))
    }

    /// `p` is memorized: a record of all of it (a record kept from a pack
    /// with other pages can share its key but end sooner).
    pub fn memorized(&self, p: &Part) -> bool {
        self.record(p.key()).is_some_and(|e| e.stage == Stage::Memorized && e.to == p.to)
    }

    /// The stretches a near goal can cover, shortest first, each from the
    /// first part not yet memorized: the next 1, 2, 3, 5 and 10 parts still
    /// to memorize ([`STRETCH_PARTS`]), the rest of the surah being
    /// learned, and the rest of its juz. Empty once the set is memorized.
    pub fn stretches(&self, cat: &Catalog) -> Vec<Stretch> {
        let order = self.order(cat);
        let todo: Vec<usize> = (0..order.len()).filter(|&i| !self.memorized(order[i])).collect();
        let Some(&i0) = todo.first() else { return Vec::new() };
        let first = order[i0];
        // The last part to memorize of the run from `i0` that `same` holds for.
        let run = |same: &dyn Fn(&Part) -> bool| {
            let end = i0 + order[i0..].iter().take_while(|p| same(p)).count();
            todo.iter().copied().take_while(|&i| i < end).last().unwrap_or(i0)
        };
        let mut ends: Vec<usize> = STRETCH_PARTS.iter().filter_map(|&n| todo.get(n - 1).copied()).collect();
        ends.push(run(&|p| p.surah == first.surah));
        ends.push(run(&|p| p.juz == first.juz));
        ends.sort_unstable();
        ends.dedup();
        ends.into_iter()
            .map(|end| {
                let left = todo.iter().take_while(|&&i| i <= end);
                Stretch { from: first.key(), to: order[end].key(), parts: left.clone().count() as u16, pages: left.map(|&i| order[i].size).sum() }
            })
            .collect()
    }

    /// Make `s` the near goal, from `today` to `days` later.
    pub fn set_target(&mut self, s: &Stretch, today: Day, days: i32) {
        self.target = Some(Target { start: today, end: today + days.max(1), from: s.from, to: s.to });
    }

    /// The parts of the learning order from `from`'s to `to`'s. None when
    /// they are not in the set in that order.
    pub fn span<'a>(&self, cat: &'a Catalog, from: PartKey, to: PartKey) -> Option<Vec<&'a Part>> {
        let order = self.order(cat);
        // By the ayah a key begins at, so a pack cut on other pages finds it.
        let at = |k: PartKey| {
            let p = cat.containing(k.surah, k.from)?;
            order.iter().position(|q| q.key() == p.key())
        };
        let (a, b) = (at(from)?, at(to)?);
        (a <= b).then(|| order[a..=b].to_vec())
    }

    /// The near goal's parts in learning order. None when there is none, or
    /// its parts are not in the set (the set was changed since).
    pub fn target_parts<'a>(&self, cat: &'a Catalog) -> Option<Vec<&'a Part>> {
        let t = self.target?;
        self.span(cat, t.from, t.to)
    }

    /// How the near goal stands on `today`.
    pub fn target_status(&self, cat: &Catalog, today: Day) -> Option<TargetStatus> {
        let t = self.target?;
        let parts = self.target_parts(cat)?;
        let total: f32 = parts.iter().map(|p| p.size).sum();
        let have: Vec<&&Part> = parts.iter().filter(|p| self.memorized(p)).collect();
        let done: f32 = have.iter().map(|p| p.size).sum();
        Some(TargetStatus { parts: have.len() as u16, of: parts.len() as u16, pace: GoalStatus::even(done, total, t.start, t.end, today) })
    }

    /// The next reward not yet earned, and parts still to go for it.
    pub fn next_reward(&self, cat: &Catalog) -> Option<(&Reward, u16)> {
        let have = self.tally(cat).parts;
        self.rewards.iter().filter(|r| r.at > have).min_by_key(|r| r.at).map(|r| (r, r.at - have))
    }

    /// The highest reward reached, if any.
    pub fn last_reward(&self, cat: &Catalog) -> Option<&Reward> {
        let have = self.tally(cat).parts;
        self.rewards.iter().filter(|r| r.at <= have).max_by_key(|r| r.at)
    }

    /// Write the `key=value` lines of the state file.
    pub fn write(&self, out: &mut String) {
        let opt = |v: Option<i32>| v.map_or(String::from("-"), |v| alloc::format!("{v}"));
        let _ = writeln!(out, "hifz_set={},{},{}", self.first, self.last, if self.downward { "down" } else { "up" });
        let _ = writeln!(out, "hifz_review={}", self.budget);
        let _ = writeln!(out, "hifz_week={}", self.week_target);
        let _ = writeln!(out, "hifz_checked={}", if self.listener { "listener" } else { "self" });
        let _ = writeln!(out, "hifz_setup={}", if self.setup { "done" } else { "new" });
        match self.goal {
            Some((a, b)) => {
                let _ = writeln!(out, "hifz_goal={a},{b}");
            }
            None => {
                let _ = writeln!(out, "hifz_goal=off");
            }
        }
        match self.target {
            Some(t) => {
                let _ = writeln!(out, "hifz_target={},{},{},{},{},{}", t.start, t.end, t.from.surah, t.from.from, t.to.surah, t.to.from);
            }
            None => {
                let _ = writeln!(out, "hifz_target=off");
            }
        }
        match self.lesson {
            Some(l) => {
                let _ = writeln!(out, "hifz_lesson={},{},{},{}", l.surah, l.from, l.to, opt(l.set));
            }
            None => {
                let _ = writeln!(out, "hifz_lesson=off");
            }
        }
        let _ = write!(out, "hifz_days=");
        for (i, d) in self.days.iter().enumerate() {
            let _ = write!(out, "{}{}", if i > 0 { "," } else { "" }, d);
        }
        let _ = writeln!(out);
        for e in &self.entries {
            let k = e.key;
            let _ = write!(out, "hifz_part={},{},{},{},{},{},{},{},", k.surah, k.from, e.to, e.stage.key(), e.learned, e.level, opt(e.last), opt(e.stamped));
            for (i, w) in e.weak.iter().enumerate() {
                let _ = write!(out, "{}{}:{}", if i > 0 { " " } else { "" }, w.ayah, w.word);
            }
            let _ = writeln!(out);
        }
        for r in &self.rewards {
            let _ = writeln!(out, "hifz_reward={},{}", r.at, one_line(&r.text));
        }
        let _ = writeln!(out, "hifz_name={}", one_line(&self.name));
        if let Some(d) = self.readied_on {
            let _ = write!(out, "hifz_readied={d},");
            for (i, k) in self.readied.iter().enumerate() {
                let _ = write!(out, "{}{}:{}", if i > 0 { " " } else { "" }, k.surah, k.from);
            }
            let _ = writeln!(out);
        }
        if let Some(d) = self.old_reviewed_on {
            let _ = writeln!(out, "hifz_old_done={d}");
        }
    }

    /// Take one line of the state file; false when the key is not one of
    /// these. Values that do not parse leave the defaults.
    pub fn read_key(&mut self, key: &str, v: &str) -> bool {
        let day = |s: &str| s.trim().parse::<Day>().ok();
        match key {
            "hifz_set" => {
                let f: Vec<&str> = v.split(',').map(str::trim).collect();
                if let [a, b, dir] = f[..] {
                    if let (Ok(a), Ok(b)) = (a.parse::<u8>(), b.parse::<u8>()) {
                        if (1..=114).contains(&a) && (a..=114).contains(&b) {
                            self.first = a;
                            self.last = b;
                            self.downward = dir != "up";
                        }
                    }
                }
            }
            "hifz_review" => self.budget = v.parse::<u16>().map(|b| b.clamp(1, 400)).unwrap_or(DEFAULT_BUDGET),
            // The first build counted the review in ayat: back to the default.
            "hifz_budget" => {}
            "hifz_week" => self.week_target = v.parse::<u8>().map(|w| w.clamp(1, 7)).unwrap_or(5),
            "hifz_checked" => self.listener = v.trim() == "listener",
            "hifz_setup" => self.setup = v.trim() == "done",
            "hifz_goal" => {
                let f: Vec<Day> = v.split(',').filter_map(day).collect();
                self.goal = match f[..] {
                    [a, b] if b > a => Some((a, b)),
                    _ => None,
                };
            }
            "hifz_target" => {
                let f: Vec<i32> = v.split(',').filter_map(day).collect();
                let key = |s: i32, a: i32| ((1..=114).contains(&s) && (1..=286).contains(&a)).then_some(PartKey { surah: s as u8, from: a as u16 });
                self.target = match f[..] {
                    [start, end, fs, fa, ts, ta] if end > start => key(fs, fa).zip(key(ts, ta)).map(|(from, to)| Target { start, end, from, to }),
                    _ => None,
                };
            }
            "hifz_lesson" => {
                let f: Vec<&str> = v.split(',').map(str::trim).collect();
                self.lesson = match f[..] {
                    [s, from, to, set] => match (s.parse::<u8>(), from.parse::<u16>(), to.parse::<u16>()) {
                        (Ok(s), Ok(from), Ok(to)) if ayah_count(s) > 0 && from >= 1 && to >= from && to <= ayah_count(s) => Some(Lesson { surah: s, from, to, set: day(set) }),
                        _ => None,
                    },
                    _ => None,
                };
            }
            "hifz_days" => {
                self.days = v.split(',').filter_map(day).collect();
                self.days.sort_unstable();
                self.days.dedup();
                let n = self.days.len();
                if n > DAYS_KEPT as usize {
                    self.days.drain(..n - DAYS_KEPT as usize);
                }
            }
            "hifz_part" => {
                let f: Vec<&str> = v.splitn(9, ',').collect();
                if let [s, from, to, stage, learned, level, last, stamped, weak] = f[..] {
                    let parsed = (s.trim().parse::<u8>(), from.trim().parse::<u16>(), to.trim().parse::<u16>(), Stage::parse(stage.trim()));
                    if let (Ok(s), Ok(from), Ok(to), Some(stage)) = parsed {
                        self.take_entry(s, from, to, stage, [learned, level, last, stamped, weak]);
                    }
                }
            }
            // The first build's records: a whole surah each.
            "hifz_surah" => {
                let f: Vec<&str> = v.splitn(7, ',').collect();
                if let [s, stage, learned, level, last, stamped, weak] = f[..] {
                    if let (Ok(s), Some(stage)) = (s.trim().parse::<u8>(), Stage::parse(stage.trim())) {
                        self.take_entry(s, 1, ayah_count(s), stage, [learned, level, last, stamped, weak]);
                    }
                }
            }
            "hifz_reward" => {
                if let Some((at, text)) = v.split_once(',') {
                    if let Ok(at) = at.trim().parse::<u16>() {
                        if self.rewards.len() < REWARDS_KEPT && at > 0 {
                            self.rewards.push(Reward { at, text: String::from(text.trim()) });
                        }
                    }
                }
            }
            "hifz_name" => self.name = String::from(v.trim()),
            "hifz_readied" => {
                if let Some((d, keys)) = v.split_once(',') {
                    if let Some(d) = day(d) {
                        self.readied_on = Some(d);
                        self.readied = keys
                            .split_whitespace()
                            .filter_map(|k| k.split_once(':'))
                            .filter_map(|(s, a)| Some(PartKey { surah: s.parse().ok()?, from: a.parse().ok()? }))
                            .take(64)
                            .collect();
                    }
                }
            }
            "hifz_old_done" => self.old_reviewed_on = day(v),
            _ => return false,
        }
        true
    }

    /// One record from the state file (`rest`: learned, level, last,
    /// stamped, weak words), checked against the surah.
    fn take_entry(&mut self, s: u8, from: u16, to: u16, stage: Stage, rest: [&str; 5]) {
        let [learned, level, last, stamped, weak] = rest;
        let n = ayah_count(s);
        if n == 0 || from == 0 || from > to || to > n {
            return;
        }
        let day = |x: &str| x.trim().parse::<Day>().ok();
        let weak = weak
            .split_whitespace()
            .filter_map(|w| {
                let (a, b) = w.split_once(':')?;
                let r = WordRef { ayah: a.parse().ok()?, word: b.parse().ok()? };
                (r.ayah >= 1 && r.ayah <= n).then_some(r)
            })
            .take(WEAK_KEPT)
            .collect();
        let e = Entry {
            key: PartKey { surah: s, from },
            to,
            stage,
            learned: learned.trim().parse::<u16>().unwrap_or(from - 1).clamp(from - 1, to),
            level: level.trim().parse::<u8>().unwrap_or(0).min(MAX_LEVEL),
            last: day(last),
            stamped: day(stamped),
            weak,
        };
        match self.entries.binary_search_by_key(&e.key, |x| x.key) {
            Ok(i) => self.entries[i] = e,
            Err(i) => self.entries.insert(i, e),
        }
    }
}

/// `s` on one line of the state file: line breaks become spaces.
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const D: Day = 20_400;

    /// The Madinah mushaf's pages roughly: Juz Amma's 564 ayat on the last
    /// 23 pages, the rest spread over pages 2 to 581, so Juz Amma's surahs
    /// stay whole and Al-Baqarah splits.
    fn cat() -> Catalog {
        let juz_amma = global(78, 1);
        Catalog::build(|g| if g >= juz_amma { 582 + ((g - juz_amma) as u32 * 23 / 564) as u16 } else { 2 + (g as u32 * 580 / juz_amma as u32) as u16 })
    }

    /// A catalog with no pages known: every surah one whole part.
    fn unpaged() -> Catalog {
        Catalog::build(|_| 0)
    }

    /// Surah `s`'s first part.
    fn part(c: &Catalog, s: u8) -> Part {
        *c.containing(s, 1).unwrap()
    }

    /// A record read back from state-file lines.
    fn read(text: &str) -> Hifz {
        let mut h = Hifz::default();
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                assert!(h.read_key(k, v), "{k} not taken");
            }
        }
        h
    }

    /// The ayah table, global indexes and juz bounds agree with the Quran.
    #[test]
    fn ayat_and_juz_add_up() {
        assert_eq!((1..=114).map(|s| ayah_count(s) as u32).sum::<u32>(), 6236);
        assert_eq!((78..=114).map(|s| ayah_count(s) as u32).sum::<u32>(), 564);
        assert_eq!((global(1, 1), global(2, 1), global(114, 6)), (0, 7, 6235));
        assert_eq!((juz_of(1, 1), juz_of(2, 141), juz_of(2, 142), juz_of(78, 1), juz_of(114, 6)), (1, 1, 2, 30, 30));
    }

    /// Long surahs become pages, short ones stay whole, and the pages add up.
    #[test]
    fn long_surahs_are_cut_by_page_and_short_ones_kept_whole() {
        let c = cat();
        let baqarah: Vec<&Part> = c.of_surah(2).collect();
        assert!(baqarah.len() > 20, "{}", baqarah.len());
        assert_eq!((baqarah[0].from, baqarah.last().unwrap().to), (1, 286));
        assert!(baqarah.windows(2).all(|w| w[0].to + 1 == w[1].from && w[1].page == w[0].page + 1));
        for s in 78..=114 {
            assert!(c.of_surah(s).count() == 1 && part(&c, s).whole(), "surah {s}");
        }
        let pages: f32 = c.parts.iter().map(|p| p.size).sum();
        assert!((pages - 603.0).abs() < 1.5, "{pages}");
        assert_eq!(c.containing(2, 50).map(|p| p.surah), Some(2));
        assert!(c.containing(2, 287).is_none());
        // Without pages every surah is one part.
        assert_eq!(Catalog::build(|_| 0).parts.len(), 114);
    }

    /// Parts come in the set's order, long surahs' pages from their start.
    #[test]
    fn order_follows_the_set() {
        let c = cat();
        let h = Hifz::default();
        let o = h.order(&c);
        assert_eq!((o[0].surah, o[1].surah, o.last().unwrap().surah, o.len()), (114, 113, 78, 37));
        assert!(h.by_surah(&c));
        assert_eq!(h.next_new(&c).map(|p| p.surah), Some(114));
        let b = Hifz { first: 1, last: 114, downward: false, ..Hifz::default() };
        let o = b.order(&c);
        assert_eq!((o[0].surah, o[1].surah, o[1].from), (1, 2, 1));
        assert!(!b.by_surah(&c));
        assert_eq!(b.set_index(), Some(3));
        // From An-Nas back over the whole Quran: Al-Baqarah's pages still
        // run from its start.
        let d = Hifz { first: 1, last: 114, downward: true, ..Hifz::default() };
        let o = d.order(&c);
        let bq: Vec<u16> = o.iter().filter(|p| p.surah == 2).map(|p| p.from).collect();
        assert!(bq.windows(2).all(|w| w[0] < w[1]));
    }

    /// Lessons learned to a part's end make it ready to be heard.
    #[test]
    fn a_lesson_learned_to_the_end_makes_the_part_ready() {
        let c = cat();
        let mut h = Hifz::default();
        h.set_lesson(&c, 113, 1, 3, Some(D));
        let p = part(&c, 113);
        assert_eq!(h.entry_of(&p).stage, Stage::Learning);
        assert_eq!(h.next_new(&c).map(|p| p.surah), Some(113));
        h.lesson_learned(&c, Some(D));
        assert_eq!((h.entry_of(&p).stage, h.entry_of(&p).learned), (Stage::Learning, 3));
        h.set_lesson(&c, 113, 4, 5, Some(D + 1));
        h.lesson_learned(&c, Some(D + 1));
        assert_eq!((h.entry_of(&p).stage, h.entry_of(&p).last), (Stage::Ready, Some(D + 1)));
        assert!(h.lesson.is_none());
        assert_eq!(h.days, vec![D, D + 1]);
    }

    /// A lesson across two pages finishes one and starts the next.
    #[test]
    fn a_lesson_over_a_page_boundary_learns_both_pages() {
        let c = cat();
        let mut h = Hifz { first: 1, last: 114, downward: false, ..Hifz::default() };
        let p1 = *c.containing(2, 1).unwrap();
        let p2 = *c.containing(2, p1.to + 1).unwrap();
        h.set_lesson(&c, 2, 1, p1.to + 2, Some(D));
        h.lesson_learned(&c, Some(D));
        assert_eq!(h.entry_of(&p1).stage, Stage::Ready);
        assert_eq!((h.entry_of(&p2).stage, h.entry_of(&p2).learned), (Stage::Learning, p1.to + 2));
        // Al-Fatiha comes first in this set, not yet learned.
        h.mark_ready(&part(&c, 1), Some(D));
        assert_eq!(h.next_new(&c).map(|p| p.key()), Some(p2.key()));
    }

    /// Ready is not memorized: a listener's stamp is.
    #[test]
    fn only_a_stamp_makes_a_part_memorized() {
        let c = cat();
        let mut h = Hifz::default();
        let p = part(&c, 114);
        h.mark_ready(&p, Some(D));
        assert_eq!(h.entry_of(&p).stage, Stage::Ready);
        assert_eq!(h.tally(&c).parts, 0);
        h.listened(&p, &[WordRef { ayah: 4, word: 1 }], true, Some(D + 1));
        let e = h.entry_of(&p);
        assert_eq!((e.stage, e.stamped, e.level), (Stage::Memorized, Some(D + 1), 1));
        assert_eq!(e.weak, vec![WordRef { ayah: 4, word: 1 }]);
        assert_eq!((h.tally(&c).parts, h.tally(&c).ayat), (1, 6));
    }

    /// Good moves up, shaky stays, forgot goes down; a prayer refreshes without a step.
    #[test]
    fn grades_move_the_ladder() {
        let c = cat();
        let mut h = Hifz::default();
        let p = part(&c, 112);
        let k = p.key();
        h.mark_ready(&p, Some(D));
        h.review(k, Grade::Good, Some(D + 1));
        h.review(k, Grade::Good, Some(D + 3));
        assert_eq!(h.entry_of(&p).level, 2);
        h.review(k, Grade::Shaky, Some(D + 7));
        assert_eq!(h.entry_of(&p).level, 2);
        h.review(k, Grade::Forgot, Some(D + 8));
        assert_eq!(h.entry_of(&p).level, 0);
        for i in 0..20 {
            h.review(k, Grade::Good, Some(D + 10 + i));
        }
        assert_eq!(h.entry_of(&p).level, MAX_LEVEL);
        h.review(k, Grade::Forgot, Some(D + 40));
        h.prayed(k, Some(D + 45));
        assert_eq!((h.entry_of(&p).level, h.entry_of(&p).last), (0, Some(D + 45)));
        // A part not yet practised in full is not reviewed.
        let q = part(&c, 100);
        h.review(q.key(), Grade::Good, Some(D));
        assert_eq!(h.entry_of(&q).stage, Stage::New);
    }

    /// Work with no clock keeps the last dated review, so the spacing holds.
    #[test]
    fn work_without_the_clock_keeps_the_last_review_date() {
        let c = cat();
        let mut h = Hifz::default();
        let p = part(&c, 112);
        h.mark_ready(&p, Some(D));
        h.review(p.key(), Grade::Good, None);
        assert_eq!((h.entry_of(&p).level, h.entry_of(&p).last), (1, Some(D)));
        h.prayed(p.key(), None);
        h.listened(&p, &[], true, None);
        h.listened(&p, &[WordRef { ayah: 1, word: 1 }], false, None);
        let e = h.entry_of(&p);
        assert_eq!((e.stage, e.last, e.stamped), (Stage::Memorized, Some(D), None));
        // Its spacing holds: a day into its two-day interval it is fresh,
        // not "never reviewed" (faded and first on the plan).
        assert_eq!((e.interval(), e.shade(Some(D + 1)), e.due(D + 1)), (2, Some(Shade::Fresh), false));
    }

    /// Starting a page over clears only a lesson in that page.
    #[test]
    fn starting_a_page_over_keeps_a_lesson_on_another_page() {
        let c = cat();
        let mut h = Hifz { first: 1, last: 114, downward: false, ..Hifz::default() };
        let p3 = *c.containing(2, 10).unwrap();
        let later = *c.containing(2, 200).unwrap();
        h.mark_ready(&p3, Some(D));
        h.set_lesson(&c, 2, later.from, later.from + 2, Some(D));
        h.reset(p3.key());
        assert!(h.record(p3.key()).is_none());
        assert_eq!(h.lesson.map(|l| l.from), Some(later.from));
        // Starting the lesson's own part over takes the lesson with it.
        h.reset(later.key());
        assert!(h.lesson.is_none());
    }

    /// A listener's slips grade the recitation.
    #[test]
    fn mistakes_grade_a_listening_session() {
        assert_eq!(Grade::from_mistakes(0), Grade::Good);
        assert_eq!(Grade::from_mistakes(2), Grade::Shaky);
        assert_eq!(Grade::from_mistakes(3), Grade::Forgot);
        let c = cat();
        let mut h = Hifz::default();
        let p = part(&c, 110);
        h.mark_ready(&p, Some(D));
        h.listened(&p, &[], true, Some(D));
        h.listened(&p, &[WordRef { ayah: 1, word: 1 }; 3], false, Some(D + 2));
        assert_eq!(h.entry_of(&p).weak.len(), 1);
        assert_eq!((h.entry_of(&p).level, h.entry_of(&p).stage), (0, Stage::Memorized));
    }

    /// Freshness falls through the four shades as the interval passes.
    #[test]
    fn a_part_left_alone_fades() {
        let mut e = Entry { key: PartKey { surah: 114, from: 1 }, to: 6, stage: Stage::Memorized, level: 3, last: Some(D), ..Entry::default() };
        assert_eq!(e.interval(), 7);
        assert_eq!(e.shade(Some(D + 3)), Some(Shade::Fresh));
        assert_eq!(e.shade(Some(D + 7)), Some(Shade::Good));
        assert!(e.due(D + 7));
        assert_eq!(e.shade(Some(D + 14)), Some(Shade::Due));
        assert_eq!(e.shade(Some(D + 15)), Some(Shade::Faded));
        assert_eq!(e.shade(None), Some(Shade::Fresh));
        e.stage = Stage::Learning;
        assert_eq!(e.shade(Some(D)), None);
    }

    /// Make surah `s` memorized on rung `level`, last reviewed `ago` days back.
    fn memorized(h: &mut Hifz, c: &Catalog, s: u8, level: u8, ago: i32) {
        let p = part(c, s);
        h.mark_ready(&p, None);
        let e = h.entry_mut(&p);
        e.stage = Stage::Memorized;
        e.level = level;
        e.last = Some(D - ago);
    }

    /// The plan: the lesson, recent parts, then the most overdue within the pages a day.
    #[test]
    fn the_plan_puts_recent_parts_first_and_keeps_to_the_budget() {
        let c = cat();
        // One page a day.
        let mut h = Hifz { budget: 4, ..Hifz::default() };
        for (s, ago) in [(114, 40), (113, 31), (112, 60), (111, 35), (110, 30)] {
            memorized(&mut h, &c, s, 5, ago);
        }
        memorized(&mut h, &c, 109, 1, 2);
        let p108 = part(&c, 108);
        h.mark_ready(&p108, Some(D));
        h.set_lesson(&c, 107, 1, 3, Some(D));
        let p = h.plan(&c, Some(D));
        let key = |s: u8| part(&c, s).key();
        assert_eq!(p.lesson.map(|l| l.surah), Some(107));
        assert_eq!(p.recent, vec![key(109)]);
        // 108 became ready by learning today: no review done, none spent.
        assert!(p.done.is_empty(), "{:?}", p.done);
        // Most overdue first (112, twice its interval), as far as a page
        // goes: the short surahs are a fraction of a page each.
        assert_eq!(p.old.first(), Some(&key(112)));
        assert!(p.pages <= 1.3, "{}", p.pages);
        assert!(!p.complete());
        let p = h.plan(&c, None);
        assert!(p.recent.is_empty() && p.old.is_empty() && p.lesson.is_some());
    }

    /// A part longer than the day's budget still comes up.
    #[test]
    fn a_long_part_still_comes_up() {
        let c = cat();
        let mut h = Hifz { budget: 2, first: 1, last: 114, downward: false, ..Hifz::default() };
        let bq = *c.containing(2, 1).unwrap();
        h.add_known(&[&bq], Some(D - 100));
        assert_eq!(h.entry_of(&bq).interval(), 7, "known parts are manzil");
        assert_eq!(h.plan(&c, Some(D)).old, vec![bq.key()]);
    }

    /// Finishing a lesson (the part becomes ready) is learning, not review:
    /// it leaves the day's review budget whole.
    #[test]
    fn a_finished_lesson_leaves_the_review_budget() {
        let c = cat();
        let mut h = Hifz { budget: 4, ..Hifz::default() };
        for s in [114, 113, 112] {
            memorized(&mut h, &c, s, 5, 60);
        }
        let before = h.plan(&c, Some(D));
        assert!(!before.old.is_empty());
        h.set_lesson(&c, 111, 1, ayah_count(111), Some(D));
        h.lesson_learned(&c, Some(D));
        assert_eq!(h.entry_of(&part(&c, 111)).stage, Stage::Ready);
        let after = h.plan(&c, Some(D));
        assert_eq!(after.old, before.old);
        assert!(after.done.is_empty());
        // Heard the same day, it is review work after all.
        h.review(part(&c, 111).key(), Grade::Good, Some(D));
        assert_eq!(h.plan(&c, Some(D)).done, vec![part(&c, 111).key()]);
    }

    /// Recent parts reviewed first do not push the day's old review out.
    #[test]
    fn the_old_review_stays_after_the_recent_ones() {
        let c = cat();
        // Half a page a day: the recent part and the old one overrun it.
        let mut h = Hifz { budget: 2, first: 1, last: 114, downward: false, ..Hifz::default() };
        let bq = *c.containing(2, 1).unwrap();
        h.add_known(&[&bq], Some(D - 100));
        memorized(&mut h, &c, 108, 1, 2);
        let p = h.plan(&c, Some(D));
        assert_eq!(p.recent, vec![part(&c, 108).key()]);
        assert_eq!(p.old, vec![bq.key()]);
        h.review(part(&c, 108).key(), Grade::Good, Some(D));
        let p = h.plan(&c, Some(D));
        assert!(p.recent.is_empty());
        assert_eq!(p.old, vec![bq.key()], "still the day's old review");
        h.review(bq.key(), Grade::Good, Some(D));
        let p = h.plan(&c, Some(D));
        assert!(p.recent.is_empty() && p.old.is_empty(), "done for today");
    }

    /// A memorized record that ends before its catalog part (kept from a
    /// pack with other pages) does not make the whole part memorized.
    #[test]
    fn a_short_record_is_not_the_whole_part() {
        let c = unpaged();
        let bq = *c.containing(2, 1).unwrap();
        let mut h = Hifz { first: 2, last: 2, downward: false, ..Hifz::default() };
        h.entries.push(Entry { key: bq.key(), to: bq.from + 4, stage: Stage::Memorized, learned: bq.from + 4, level: 2, ..Entry::default() });
        assert!(!h.memorized(&bq));
        assert_eq!(h.tally(&c).parts, 0);
        h.entries[0].to = bq.to;
        assert!(h.memorized(&bq));
    }

    /// With only recent parts due, the budget holds: none of them takes the
    /// old review's place, and the plan is empty once the budget is spent.
    #[test]
    fn recent_parts_alone_keep_to_the_budget() {
        let c = cat();
        // One page a day; four page-long parts of Al-Baqarah, all due.
        let mut h = Hifz { budget: 4, first: 1, last: 114, downward: false, ..Hifz::default() };
        let pages: Vec<Part> = c.of_surah(2).take(4).copied().collect();
        for (i, p) in pages.iter().enumerate() {
            h.mark_ready(p, None);
            let e = h.entry_mut(p);
            e.level = 1;
            e.last = Some(D - 5 - i as Day);
        }
        let plan = h.plan(&c, Some(D));
        assert_eq!(plan.recent.len(), 2);
        assert!(plan.old.is_empty(), "{:?}", plan.old);
        for k in plan.recent {
            h.review(k, Grade::Good, Some(D));
        }
        let plan = h.plan(&c, Some(D));
        assert!(plan.recent.is_empty() && plan.old.is_empty(), "{plan:?}");
    }

    /// Two recent parts due, the first review using the budget: the old
    /// review keeps its place, and the second recent one does not take it.
    #[test]
    fn the_old_review_stays_after_two_recent_ones() {
        let c = cat();
        let mut h = Hifz { budget: 1, first: 1, last: 114, downward: false, ..Hifz::default() };
        let bq = *c.containing(2, 1).unwrap();
        h.add_known(&[&bq], Some(D - 100));
        // Al-Baqarah just due; the recent ones more overdue, so they rank
        // ahead of it.
        let iv = h.entry_of(&bq).interval();
        h.entry_mut(&bq).last = Some(D - iv);
        memorized(&mut h, &c, 108, 1, 4);
        memorized(&mut h, &c, 109, 1, 5);
        let plan = h.plan(&c, Some(D));
        assert_eq!(plan.recent.len(), 2);
        assert_eq!(plan.old, vec![bq.key()]);
        h.review(plan.recent[0], Grade::Good, Some(D));
        let plan = h.plan(&c, Some(D));
        assert_eq!(plan.old, vec![bq.key()], "{plan:?}");
        assert!(plan.recent.is_empty(), "{plan:?}");
    }

    /// Adding a part as known makes a short record with its key the whole
    /// part, and the next part to learn passes a short record by.
    #[test]
    fn a_short_record_grows_to_the_part() {
        let c = unpaged();
        let bq = *c.containing(2, 1).unwrap();
        let mut h = Hifz { first: 2, last: 2, downward: false, ..Hifz::default() };
        h.entries.push(Entry { key: bq.key(), to: bq.from + 4, stage: Stage::Memorized, learned: bq.from + 4, level: 2, ..Entry::default() });
        assert_eq!(h.next_new(&c).map(|p| p.key()), Some(bq.key()));
        h.add_known(&[&bq], Some(D));
        let e = h.entry_of(&bq);
        assert_eq!((e.to, e.learned), (bq.to, bq.to));
        assert!(h.memorized(&bq));
        assert_ne!(h.next_new(&c).map(|p| p.key()), Some(bq.key()));
    }

    /// A lesson past a short Ready record grows it to the part, still being
    /// learned, and the progress survives a save: the next lesson starts
    /// after it.
    #[test]
    fn a_lesson_past_a_short_record_keeps_its_progress() {
        let c = unpaged();
        let bq = *c.containing(2, 1).unwrap();
        let five = bq.from + 4;
        let mut h = Hifz { first: 2, last: 2, downward: false, ..Hifz::default() };
        h.entries.push(Entry { key: bq.key(), to: five, stage: Stage::Ready, learned: five, last: Some(D), ..Entry::default() });
        assert_eq!(h.next_new(&c).map(|p| p.key()), Some(bq.key()));
        h.set_lesson(&c, 2, five + 1, five + 3, Some(D + 1));
        h.lesson_learned(&c, Some(D + 1));
        let mut out = String::new();
        h.write(&mut out);
        let h = read(&out);
        let e = h.entry_of(&bq);
        assert_eq!((e.stage, e.to, e.learned), (Stage::Learning, bq.to, five + 3));
        assert_eq!(e.learned + 1, five + 4, "the next lesson starts after the last");
        assert!(!h.memorized(&bq));
        assert_eq!(h.next_new(&c).map(|p| p.key()), Some(bq.key()));
    }

    /// Practising the whole part makes a short Ready record Ready for all of
    /// it; one that already covers the part is left as it is.
    #[test]
    fn whole_part_practice_grows_a_short_ready_record() {
        let c = unpaged();
        let bq = *c.containing(2, 1).unwrap();
        let mut h = Hifz { first: 2, last: 2, downward: false, ..Hifz::default() };
        h.entries.push(Entry { key: bq.key(), to: bq.from + 4, stage: Stage::Ready, learned: bq.from + 4, level: 1, last: Some(D), ..Entry::default() });
        h.mark_ready(&bq, Some(D + 1));
        let e = h.entry_of(&bq).clone();
        assert_eq!((e.stage, e.to, e.learned, e.last), (Stage::Ready, bq.to, bq.to, Some(D + 1)));
        assert_ne!(h.next_new(&c).map(|p| p.key()), Some(bq.key()));
        h.entry_mut(&bq).level = 2;
        h.mark_ready(&bq, Some(D + 2));
        assert_eq!((h.entry_of(&bq).level, h.entry_of(&bq).last), (2, Some(D + 1)));
    }

    /// A listener's stamp on an old part meets the day's old review; one on
    /// a recent part does not.
    #[test]
    fn a_stamp_on_an_old_part_is_the_old_review() {
        let c = unpaged();
        let bq = *c.containing(2, 1).unwrap();
        let mut h = Hifz { first: 2, last: 2, downward: false, ..Hifz::default() };
        h.entries.push(Entry { key: bq.key(), to: bq.to, stage: Stage::Ready, learned: bq.to, level: RECENT_LEVEL, last: Some(D), ..Entry::default() });
        h.listened(&bq, &[], true, Some(D + 9));
        assert_eq!(h.old_reviewed_on, None);
        h.entry_mut(&bq).level = RECENT_LEVEL + 1;
        h.listened(&bq, &[], true, Some(D + 20));
        assert_eq!(h.old_reviewed_on, Some(D + 20));
    }

    /// A record that is not its catalog part counts by its own ayat.
    #[test]
    fn a_record_counts_its_own_size() {
        let c = cat();
        let bq = *c.containing(2, 1).unwrap();
        assert!(bq.to > bq.from);
        assert_eq!(c.size(bq.key(), bq.to), bq.size);
        assert_eq!(c.size(bq.key(), bq.from), 1.0 / 15.0);
    }

    /// Known juz come due a day's share at a time over their first interval.
    #[test]
    fn known_juz_come_due_spread_out() {
        let c = cat();
        // Two pages a day; Juz 29 and 30 known from before.
        let mut h = Hifz { budget: 8, ..Hifz::default() };
        let known: Vec<&Part> = c.parts.iter().filter(|p| p.juz >= 29).collect();
        let pages: f32 = known.iter().map(|p| p.size).sum();
        h.add_known(&known, Some(D));
        let e = h.entry_of(known[0]);
        assert_eq!(e.stage, Stage::Memorized);
        // The shortest rung that holds them at 2 pages a day; nothing due
        // today.
        let level = e.level as usize;
        assert!(e.interval() as f32 >= pages / 2.0 && INTERVALS[level - 1] as f32 * 2.0 < pages, "{pages} pages, {} days", e.interval());
        assert!(h.plan(&c, Some(D)).reviews().next().is_none());
        // Each day after brings about a day's share, never a flood.
        for d in 1..=e.interval() {
            let p = h.plan(&c, Some(D + d));
            assert!(p.pages <= 3.5, "day {d}: {} pages", p.pages);
            for k in p.reviews().collect::<Vec<_>>() {
                h.review(k, Grade::Good, Some(D + d));
            }
        }
        // By then nearly every known part has come up once (the budget may
        // leave the last day's share for the next).
        let reviewed = h.entries.iter().filter(|e| e.last.is_some_and(|l| l > D)).count();
        assert!(reviewed * 10 >= known.len() * 9, "{reviewed} of {}", known.len());
        // Known parts count for the set.
        assert_eq!(h.tally(&c).parts, 37);
    }

    /// The week marks the days with work.
    #[test]
    fn the_week_shows_days_with_work() {
        let c = cat();
        let mut h = Hifz::default();
        let p = part(&c, 114);
        h.mark_ready(&p, Some(D - 6));
        h.review(p.key(), Grade::Good, Some(D - 2));
        h.prayed(p.key(), Some(D));
        assert_eq!(h.week(D), [true, false, false, false, true, false, true]);
        h.worked(Some(D + DAYS_KEPT));
        assert!(h.days.iter().all(|&d| d > D));
    }

    /// The goal compares pages memorized with an even pace.
    #[test]
    fn goal_status_measures_the_even_pace_in_pages() {
        let c = cat();
        let mut h = Hifz { goal: Some((D, D + 100)), ..Hifz::default() };
        for s in [114, 113, 112] {
            memorized(&mut h, &c, s, 1, 0);
        }
        let g = h.goal_status(&c, D + 10).unwrap();
        assert!((g.total - 23.0).abs() < 0.6, "{}", g.total);
        assert!(g.done > 0.2 && g.done < 1.0, "{}", g.done);
        assert!((g.expected - g.total / 10.0).abs() < 0.01);
        assert_eq!(g.days_left, 90);
        assert!(g.ahead() < 0.0);
        assert!(Hifz::default().goal_status(&c, D).is_none());
    }

    /// A near goal is offered from the first part not yet memorized: the
    /// next few surahs, and the rest of the juz.
    #[test]
    fn near_goals_reach_a_few_parts_ahead() {
        let c = cat();
        let mut h = Hifz::default();
        // An-Nas and Al-Ikhlas are known; Al-Falaq (113) is the first to go.
        for s in [114, 112] {
            memorized(&mut h, &c, s, 1, 0);
        }
        let st = h.stretches(&c);
        let ends: Vec<(u8, u16)> = st.iter().map(|s| (s.to.surah, s.parts)).collect();
        // 1, 2, 3, 5, 10 surahs still to learn (112 is passed over), then
        // the 35 left of Juz Amma.
        assert_eq!(ends, vec![(113, 1), (111, 2), (110, 3), (108, 5), (103, 10), (78, 35)]);
        assert!(st.iter().all(|s| s.from == PartKey { surah: 113, from: 1 }));
        assert!(st.windows(2).all(|w| w[0].pages < w[1].pages));
        // Three surahs in three weeks.
        h.set_target(&st[2], D, 21);
        let t = h.target_status(&c, D).unwrap();
        // Al-Ikhlas, inside the stretch, already counts.
        assert_eq!((t.parts, t.of, t.pace.days_left, t.reached()), (1, 4, 21, false));
        for s in [113, 111] {
            memorized(&mut h, &c, s, 1, 0);
        }
        let t = h.target_status(&c, D + 7).unwrap();
        assert_eq!((t.parts, t.of, t.pace.days_left), (3, 4, 14));
        assert!(t.pace.ahead() > 0.0);
        memorized(&mut h, &c, 110, 1, 0);
        assert!(h.target_status(&c, D + 30).unwrap().reached());
        // The next ones begin after it.
        assert_eq!(h.stretches(&c)[0].to.surah, 109);
        // Another set does not have these parts in a row from its start:
        // the goal waits, and is back with the set.
        let juz_amma = (h.first, h.last, h.downward);
        (h.first, h.last, h.downward) = (1, 20, false);
        assert!(h.target_status(&c, D).is_none());
        (h.first, h.last, h.downward) = juz_amma;
        assert!(h.target_status(&c, D).is_some());
        // Nothing to offer once the set is memorized.
        let all: Vec<&Part> = h.order(&c);
        h.add_known(&all, Some(D));
        assert!(h.stretches(&c).is_empty());
        assert!(Hifz::default().target_status(&c, D).is_none());
    }

    /// A set learned page by page offers pages, the surah and the juz.
    #[test]
    fn near_goals_of_a_paged_set_end_on_the_surah_and_the_juz() {
        let c = cat();
        let mut h = Hifz { first: 1, last: 114, downward: false, ..Hifz::default() };
        let st = h.stretches(&c);
        // Al-Fatihah, pages of Al-Baqarah after it, and the first juz whole.
        assert_eq!((st[0].to.surah, st[0].parts), (1, 1));
        assert_eq!((st[1].to.surah, st[1].parts), (2, 2));
        let juz = c.find(st.last().unwrap().to).unwrap();
        assert_eq!((juz.juz, juz_of(2, juz.to + 1)), (1, 2));
        // With Al-Fatihah known the surah being learned is Al-Baqarah: its
        // end is offered too, past the juz.
        h.add_known(&[c.containing(1, 1).unwrap()], Some(D));
        let st = h.stretches(&c);
        let last = c.find(st.last().unwrap().to).unwrap();
        assert_eq!((last.surah, last.to), (2, 286));
        assert_eq!(c.find(st[st.len() - 2].to).unwrap().juz, 1);
    }

    /// Rewards count memorized parts.
    #[test]
    fn rewards_count_memorized_parts() {
        let c = cat();
        let mut h = Hifz::default();
        h.rewards.push(Reward { at: 3, text: "Ice cream".into() });
        h.rewards.push(Reward { at: 1, text: "Park".into() });
        assert_eq!(h.next_reward(&c).map(|(r, n)| (r.text.as_str(), n)), Some(("Park", 1)));
        memorized(&mut h, &c, 114, 1, 0);
        assert_eq!(h.next_reward(&c).map(|(r, n)| (r.text.as_str(), n)), Some(("Ice cream", 2)));
        assert_eq!(h.last_reward(&c).map(|r| r.text.as_str()), Some("Park"));
    }

    /// What is written reads back the same; bad lines change nothing.
    #[test]
    fn state_lines_round_trip() {
        let c = cat();
        let mut h = Hifz { goal: Some((D, D + 200)), budget: 12, week_target: 4, name: "Yusuf".into(), ..Hifz::default() };
        h.target = Some(Target { start: D, end: D + 14, from: PartKey { surah: 113, from: 1 }, to: PartKey { surah: 110, from: 1 } });
        let p = part(&c, 114);
        h.mark_ready(&p, Some(D));
        h.listened(&p, &[WordRef { ayah: 2, word: 1 }, WordRef { ayah: 5, word: 3 }], true, Some(D + 1));
        h.mark_ready(&part(&c, 113), None);
        h.set_lesson(&c, 112, 1, 2, Some(D + 2));
        let bq = *c.containing(2, 30).unwrap();
        h.add_known(&[&bq], Some(D));
        h.rewards.push(Reward { at: 5, text: "Bike ride, with Baba".into() });
        h.mark_ready(&part(&c, 111), Some(D + 2));
        h.old_reviewed_on = Some(D + 2);
        let mut out = String::new();
        h.write(&mut out);
        assert_eq!(read(&out), h);
        let mut d = Hifz::default();
        assert!(!d.read_key("page", "3"));
        assert!(d.read_key("hifz_part", "200,1,3,memorized,1,1,-,-,"));
        assert!(d.read_key("hifz_part", "2,5,1,memorized,1,1,-,-,"));
        assert!(d.read_key("hifz_lesson", "114,3,99,-"));
        assert!(d.read_key("hifz_set", "90,80,down"));
        assert_eq!(d, Hifz::default());
    }

    /// A first-build whole-surah record spreads over the surah's pages as far as it went.
    #[test]
    fn a_whole_surah_record_spreads_over_its_pages() {
        let c = cat();
        let mut h = Hifz { first: 1, last: 114, downward: false, ..Hifz::default() };
        // The first build's records: Al-Baqarah memorized whole, with a word
        // to watch in ayah 100; Al-Imran learned to ayah 20; Juz Amma's
        // An-Nas already one part.
        assert!(h.read_key("hifz_surah", &alloc::format!("2,memorized,286,4,{},{},100:2", D - 3, D - 30)));
        assert!(h.read_key("hifz_surah", "3,learning,20,0,-,-,"));
        assert!(h.read_key("hifz_surah", &alloc::format!("114,memorized,6,5,{},-,", D - 1)));
        assert!(h.fit(&c));
        let bq: Vec<&Part> = c.of_surah(2).collect();
        for p in &bq {
            let e = h.entry_of(p);
            assert_eq!((e.stage, e.level, e.last, e.learned), (Stage::Memorized, 4, Some(D - 3), p.to), "page {}", p.page);
        }
        let with_word = c.containing(2, 100).unwrap();
        assert_eq!(h.entry_of(with_word).weak, vec![WordRef { ayah: 100, word: 2 }]);
        assert!(bq.iter().filter(|p| p.key() != with_word.key()).all(|p| h.entry_of(p).weak.is_empty()));
        // Al-Imran: the pages learned in full are ready to be heard, the one
        // learning stops at ayah 20, the rest are new.
        let im: Vec<&Part> = c.of_surah(3).collect();
        for p in &im {
            let e = h.entry_of(p);
            let want = if p.to <= 20 {
                Stage::Ready
            } else if p.from <= 20 {
                Stage::Learning
            } else {
                Stage::New
            };
            assert_eq!(e.stage, want, "ayat {}-{}", p.from, p.to);
            if want == Stage::Learning {
                assert_eq!(e.learned, 20);
            }
        }
        assert!(h.record(c.containing(3, 200).unwrap().key()).is_none());
        // An-Nas was a part already; nothing left to fit.
        assert_eq!(h.entry_of(&part(&c, 114)).level, 5);
        assert!(!h.fit(&c));
        // The fitted records are what the state file keeps.
        let mut out = String::new();
        h.write(&mut out);
        assert_eq!(read(&out), h);
    }

    /// Fitting fills the parts a record covers.
    #[test]
    fn a_part_with_its_own_record_keeps_it() {
        let c = cat();
        let mut h = Hifz::default();
        let p2 = *c.containing(2, 1).unwrap();
        h.add_known(&[&p2], Some(D));
        let own = h.entry_of(&p2);
        assert!(h.read_key("hifz_surah", "2,ready,286,0,-,-,"));
        // The surah record's key is the first page's: it replaced that
        // page's own record when read, so here the first page takes it.
        assert!(h.fit(&c));
        assert_eq!(h.entry_of(&p2).stage, Stage::Ready);
        assert_ne!(own.stage, Stage::Ready);
        let p3 = *c.containing(2, p2.to + 1).unwrap();
        assert_eq!(h.entry_of(&p3).stage, Stage::Ready);
    }

    /// Without the pages of a surah, its records are left as they are.
    #[test]
    fn records_wait_for_a_pack_with_their_pages() {
        let c = cat();
        let mut h = Hifz { first: 1, last: 114, downward: false, ..Hifz::default() };
        let pages: Vec<Part> = c.of_surah(2).take(3).copied().collect();
        h.add_known(&pages.iter().collect::<Vec<_>>(), Some(D));
        assert!(h.read_key("hifz_surah", "3,memorized,200,2,-,-,"));
        let before = h.clone();
        // No page data at all: every surah whole, nothing fitted.
        let none = Catalog::build(|_| 0);
        assert!(!none.is_paged(2));
        assert!(!h.fit(&none));
        assert_eq!(h, before);
        // A pack with Al-Fatiha and the first page of Al-Baqarah only (the
        // test pack): Al-Baqarah is not paged, so its page records stay.
        let first_page_end = pages[0].to;
        let subset = Catalog::build(|g| match quran_pack::ayah_number(g) {
            Some((1, _)) => 1,
            Some((2, a)) if a <= first_page_end => 2,
            _ => 0,
        });
        assert!(subset.is_paged(1) && !subset.is_paged(2) && !subset.is_paged(3));
        assert_eq!(subset.of_surah(2).count(), 1, "an unpaged surah stays whole");
        assert!(!h.fit(&subset));
        assert_eq!(h, before);
        // With the pages, Al-Imran's record is fitted and Al-Baqarah's kept.
        assert!(h.fit(&c));
        assert!(pages.iter().all(|p| h.entry_of(p).stage == Stage::Memorized));
        assert!(c.of_surah(3).all(|p| h.entry_of(p).stage == Stage::Memorized));
    }

    /// A lesson that skips ayat does not learn the part past them.
    #[test]
    fn a_lesson_that_skips_ayat_leaves_the_part_learning() {
        let c = cat();
        let p = part(&c, 114);
        let mut h = Hifz::default();
        h.set_lesson(&c, 114, 6, 6, Some(D));
        h.lesson_learned(&c, Some(D));
        assert_eq!((h.entry_of(&p).stage, h.entry_of(&p).learned), (Stage::Learning, 0));
        h.set_lesson(&c, 114, 1, 5, Some(D + 1));
        h.lesson_learned(&c, Some(D + 1));
        assert_eq!((h.entry_of(&p).stage, h.entry_of(&p).learned), (Stage::Learning, 5));
        h.set_lesson(&c, 114, 6, 6, Some(D + 2));
        h.lesson_learned(&c, Some(D + 2));
        assert_eq!(h.entry_of(&p).stage, Stage::Ready);
    }

    /// Records that one part now covers are combined, not the first kept.
    #[test]
    fn fitting_combines_the_records_of_one_part() {
        let c = cat();
        let p = part(&c, 114);
        let mut h = read("hifz_part=114,1,3,memorized,3,5,20390,-,1:2\nhifz_part=114,4,6,memorized,6,3,20380,-,5:1\n");
        assert!(h.fit(&c));
        let e = h.entry_of(&p);
        assert_eq!((e.stage, e.learned, e.level, e.last, e.weak.len()), (Stage::Memorized, 6, 3, Some(20380), 2));
        // One record still being learned: the part is learned as far as
        // the records reach without a gap.
        let mut h = read("hifz_part=114,1,3,memorized,3,5,20390,-,\nhifz_part=114,4,6,learning,5,0,-,-,\n");
        assert!(h.fit(&c));
        assert_eq!((h.entry_of(&p).stage, h.entry_of(&p).learned), (Stage::Learning, 5));
        // Memorized in part, ready in part: ready, at the weaker level,
        // with no stamp from the memorized half.
        let mut h = read("hifz_part=114,1,3,memorized,3,2,20390,20380,\nhifz_part=114,4,6,ready,6,4,20385,-,\n");
        assert!(h.fit(&c));
        let e = h.entry_of(&p);
        assert_eq!((e.stage, e.learned, e.level, e.last, e.stamped), (Stage::Ready, 6, 2, Some(20385), None));
    }

    /// The first build's state lines still read.
    #[test]
    fn the_first_builds_lines_still_read() {
        let h = read("hifz_set=78,114,down\nhifz_budget=40\nhifz_surah=114,memorized,6,5,20390,20380,1:2 3:1\nhifz_surah=105,ready,5,0,20398,-,\n");
        let c = cat();
        let e = h.entry_of(&part(&c, 114));
        assert_eq!((e.stage, e.level, e.to, e.weak.len()), (Stage::Memorized, 5, 6, 2));
        assert_eq!(h.entry_of(&part(&c, 105)).stage, Stage::Ready);
        assert_eq!(h.budget, DEFAULT_BUDGET);
    }
}

/// The catalog cut by the real pack's pages, when it is built here
/// (`out/pack_all`; skipped where it is not, as on CI).
#[cfg(test)]
mod real_pack {
    extern crate std;

    use super::*;

    /// With the real pack: Juz Amma and Tabarak whole, Al-Baqarah its 48 pages.
    #[test]
    fn the_madinah_pages_cut_the_parts_as_students_learn_them() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../out/pack_all/pack.idx");
        let Ok(bytes) = std::fs::read(path) else { return };
        let idx = PackIndex::parse(&bytes).unwrap();
        let c = Catalog::from_pack(&idx);
        assert!((1..=114).all(|s| c.is_paged(s)));
        // Every surah of Juz Amma and Juz Tabarak is whole.
        for s in 67..=114 {
            assert_eq!(c.of_surah(s).count(), 1, "surah {s}");
        }
        // Al-Baqarah is learned page by page: pages 2 to 49.
        let bq: Vec<&Part> = c.of_surah(2).collect();
        assert_eq!((bq.len(), bq[0].page, bq.last().unwrap().page), (48, 2, 49));
        // Al-Fatiha whole on page 1; about 604 pages in all.
        assert_eq!((c.of_surah(1).count(), c.parts[0].page), (1, 1));
        let pages: f32 = c.parts.iter().map(|p| p.size).sum();
        assert!((pages - 604.0).abs() < 0.5, "{pages}");
        let juz30: f32 = c.parts.iter().filter(|p| p.juz == 30).map(|p| p.size).sum();
        assert!((juz30 - 23.0).abs() < 1.0, "{juz30}");
    }
}
