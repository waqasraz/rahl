//! Memorization (hifz): which surahs of a set (Juz Amma by default) are
//! being learned, are ready, or are memorized; when each was last reviewed;
//! the words a listener caught; and from that, what to do today.
//!
//! The day's work follows the madrasa's three parts:
//!
//! - **sabaq**, the new lesson: ayat of the surah being learned, usually
//!   set in class ([`Lesson`]);
//! - **sabqi**, the recent surahs: memorized lately, still fragile
//!   (level ≤ [`RECENT_LEVEL`]), reviewed often;
//! - **manzil**, the older surahs, on a rotation: each comes back when its
//!   interval has passed, most overdue first, as many as the day's review
//!   budget holds.
//!
//! Review spacing is a Leitner ladder ([`INTERVALS`]): a clean recitation
//! moves a surah one rung up (reviewed less often), a shaky one keeps it
//! where it is, a forgotten one sends it back to the bottom. How long it
//! has gone unreviewed against its interval gives its [`Shade`], the four
//! tones the progress map draws it in: a surah left alone fades.
//!
//! A surah becomes **Ready** when the learner has practised all of it, and
//! **Memorized** only when a listener (a parent, the teacher) hears it and
//! stamps it: the learner's own say-so is practice, the stamp is the real
//! thing.
//!
//! Days are local calendar days ([`Day`], as in [`crate::progress`]); with
//! the clock not set, grades still move the ladder but nothing is dated.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

pub use crate::progress::Day;

/// Days between reviews on each rung of the ladder.
pub const INTERVALS: [i32; 7] = [1, 2, 4, 7, 14, 30, 60];
/// The top rung.
pub const MAX_LEVEL: u8 = (INTERVALS.len() - 1) as u8;
/// Rungs up to this one count as recent (sabqi) rather than old (manzil).
pub const RECENT_LEVEL: u8 = 2;
/// Words kept per surah from listening sessions (most recent last).
pub const WEAK_KEPT: usize = 24;
/// Days with hifz work kept: the week shown and slack.
pub const DAYS_KEPT: i32 = 35;
/// Rewards kept.
pub const REWARDS_KEPT: usize = 8;
/// More mistakes than this send the surah back to the bottom rung.
pub const SHAKY_MISTAKES: usize = 2;

/// Juz Amma: the default set, An-Naba (78) to An-Nas (114).
pub const JUZ_AMMA: (u8, u8) = (78, 114);

/// Ayat in surah `s` (1..=114; 0 outside).
pub fn ayah_count(s: u8) -> u16 {
    s.checked_sub(1).and_then(|i| quran_pack::SURAH_AYAHS.get(i as usize)).copied().unwrap_or(0)
}

/// Where a surah stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Stage {
    /// Not started.
    #[default]
    New,
    /// Being learned: [`Entry::learned`] ayat so far.
    Learning,
    /// Practised in full by the learner, waiting for a listener's stamp.
    Ready,
    /// Heard and stamped by a listener.
    Memorized,
}

impl Stage {
    fn key(self) -> &'static str {
        match self {
            Stage::New => "new",
            Stage::Learning => "learning",
            Stage::Ready => "ready",
            Stage::Memorized => "memorized",
        }
    }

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

/// One surah's record.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Entry {
    pub surah: u8,
    pub stage: Stage,
    /// Ayat learned so far (the whole surah once Ready).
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
    fn new(surah: u8) -> Self {
        Entry { surah, ..Entry::default() }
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

/// How fresh a surah in the rotation is: the map's four tones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shade {
    /// Reviewed within half its interval: black.
    Fresh,
    /// Within its interval: dark gray.
    Good,
    /// Up to twice its interval: light gray.
    Due,
    /// Longer: only its outline is left.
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

/// A reward for memorizing `at` surahs of the set, set by a parent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reward {
    pub at: u16,
    pub text: String,
}

/// What to do today.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Plan {
    /// Sabaq: the lesson, while not yet learned.
    pub lesson: Option<Lesson>,
    /// Sabqi: recent surahs due today.
    pub recent: Vec<u8>,
    /// Manzil: older surahs due today, within the budget.
    pub old: Vec<u8>,
    /// Surahs reviewed today already.
    pub done: Vec<u8>,
}

impl Plan {
    /// Every review on the plan, recent first.
    pub fn reviews(&self) -> impl Iterator<Item = u8> + '_ {
        self.recent.iter().chain(self.old.iter()).copied()
    }

    /// Nothing left to do today.
    pub fn complete(&self) -> bool {
        self.lesson.is_none() && self.recent.is_empty() && self.old.is_empty()
    }

    /// Ayat still to review today.
    pub fn ayat(&self) -> u32 {
        self.reviews().map(|s| ayah_count(s) as u32).sum()
    }
}

/// How the goal stands on a day.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GoalStatus {
    /// Ayat of the set memorized (stamped), and in the whole set.
    pub done: u32,
    pub total: u32,
    /// Ayat that should be memorized by today to finish on time.
    pub expected: u32,
    /// Days to the goal (negative once it has passed).
    pub days_left: i32,
    /// Ayat a week needed from today to finish on time.
    pub per_week: f32,
}

impl GoalStatus {
    /// Ayat ahead of the even pace (negative: behind).
    pub fn ahead(&self) -> i32 {
        self.done as i32 - self.expected as i32
    }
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
    /// Surahs with any record, by number.
    pub entries: Vec<Entry>,
    pub lesson: Option<Lesson>,
    /// Ayat of review a day (sabqi and manzil together).
    pub budget: u16,
    /// The goal: the whole set memorized between these days.
    pub goal: Option<(Day, Day)>,
    /// Days with hifz work, oldest first, the last [`DAYS_KEPT`].
    pub days: Vec<Day>,
    /// Days of work a week the learner aims for (a forgiving streak).
    pub week_target: u8,
    pub rewards: Vec<Reward>,
    /// The learner's name, for the certificate.
    pub name: String,
}

impl Default for Hifz {
    fn default() -> Self {
        Hifz {
            first: JUZ_AMMA.0,
            last: JUZ_AMMA.1,
            downward: true,
            entries: Vec::new(),
            lesson: None,
            budget: 40,
            goal: None,
            days: Vec::new(),
            week_target: 5,
            rewards: Vec::new(),
            name: String::new(),
        }
    }
}

impl Hifz {
    /// The set's surahs in learning order.
    pub fn order(&self) -> impl Iterator<Item = u8> + '_ {
        let (a, b) = (self.first, self.last.max(self.first));
        let down = self.downward;
        (0..=(b - a)).map(move |i| if down { b - i } else { a + i })
    }

    /// Surah `s`'s record (a fresh one when it has none).
    pub fn entry(&self, s: u8) -> Entry {
        self.entries.iter().find(|e| e.surah == s).cloned().unwrap_or_else(|| Entry::new(s))
    }

    fn entry_mut(&mut self, s: u8) -> &mut Entry {
        let i = match self.entries.binary_search_by_key(&s, |e| e.surah) {
            Ok(i) => i,
            Err(i) => {
                self.entries.insert(i, Entry::new(s));
                i
            }
        };
        &mut self.entries[i]
    }

    /// Surahs of the set memorized, and their ayat.
    pub fn memorized(&self) -> (u16, u32) {
        self.order().filter(|&s| self.entry(s).stage == Stage::Memorized).fold((0, 0), |(n, a), s| (n + 1, a + ayah_count(s) as u32))
    }

    /// Surahs in the set.
    pub fn surah_count(&self) -> u16 {
        (self.last.max(self.first) - self.first) as u16 + 1
    }

    /// The next surah to learn: the lesson's, else the first in order not
    /// yet started.
    pub fn next_new(&self) -> Option<u8> {
        if let Some(l) = self.lesson {
            return Some(l.surah);
        }
        self.order().find(|&s| self.entry(s).stage == Stage::New || self.entry(s).stage == Stage::Learning)
    }

    /// Note `today` as a day with work (a lesson practised, part of a
    /// surah recited) without grading anything.
    pub fn worked(&mut self, today: Option<Day>) {
        self.note_day(today);
    }

    fn note_day(&mut self, today: Option<Day>) {
        let Some(d) = today else { return };
        if let Err(i) = self.days.binary_search(&d) {
            self.days.insert(i, d);
        }
        let keep_from = d - (DAYS_KEPT - 1);
        self.days.retain(|&x| x >= keep_from);
    }

    /// Set the lesson (from class): ayat `from..=to` of surah `s`, which
    /// becomes the surah being learned.
    pub fn set_lesson(&mut self, s: u8, from: u16, to: u16, today: Option<Day>) {
        let n = ayah_count(s);
        if n == 0 {
            return;
        }
        let from = from.clamp(1, n);
        let to = to.clamp(from, n);
        self.lesson = Some(Lesson { surah: s, from, to, set: today });
        let e = self.entry_mut(s);
        if e.stage == Stage::New {
            e.stage = Stage::Learning;
        }
    }

    /// The learner has the lesson by heart: its ayat count as learned, and
    /// a surah learned to its end becomes Ready.
    pub fn lesson_learned(&mut self, today: Option<Day>) {
        let Some(l) = self.lesson.take() else { return };
        self.note_day(today);
        let n = ayah_count(l.surah);
        let e = self.entry_mut(l.surah);
        if e.stage == Stage::New {
            e.stage = Stage::Learning;
        }
        e.learned = e.learned.max(l.to).min(n);
        if e.learned >= n && e.stage == Stage::Learning {
            e.stage = Stage::Ready;
            e.level = 0;
            e.last = today;
        }
    }

    /// The learner practised the whole of `s` and says it is ready to be
    /// heard.
    pub fn mark_ready(&mut self, s: u8, today: Option<Day>) {
        self.note_day(today);
        if self.lesson.map(|l| l.surah) == Some(s) {
            self.lesson = None;
        }
        let n = ayah_count(s);
        let e = self.entry_mut(s);
        if matches!(e.stage, Stage::New | Stage::Learning) {
            e.stage = Stage::Ready;
            e.learned = n;
            e.level = 0;
            e.last = today;
        }
    }

    /// A review of `s` (the learner's own, with the text hidden).
    pub fn review(&mut self, s: u8, grade: Grade, today: Option<Day>) {
        self.note_day(today);
        let e = self.entry_mut(s);
        if !e.stage.reviewed() {
            return;
        }
        e.level = match grade {
            Grade::Good => (e.level + 1).min(MAX_LEVEL),
            Grade::Shaky => e.level,
            Grade::Forgot => 0,
        };
        e.last = today;
    }

    /// `s` was recited in a prayer today: it counts as fresh, without
    /// moving up the ladder (nobody checked it).
    pub fn prayed(&mut self, s: u8, today: Option<Day>) {
        self.note_day(today);
        let e = self.entry_mut(s);
        if e.stage.reviewed() {
            e.last = today;
        }
    }

    /// A listener heard `s` and caught `mistakes`; `stamp` makes a Ready
    /// surah Memorized. The mistakes grade it as a review too.
    pub fn listened(&mut self, s: u8, mistakes: &[WordRef], stamp: bool, today: Option<Day>) {
        self.note_day(today);
        let lesson_surah = self.lesson.map(|l| l.surah);
        let n = ayah_count(s);
        let grade = Grade::from_mistakes(mistakes.len());
        let e = self.entry_mut(s);
        e.note_weak(mistakes);
        if stamp {
            e.stage = Stage::Memorized;
            e.learned = n;
            e.stamped = today.or(e.stamped);
            if lesson_surah == Some(s) {
                self.lesson = None;
            }
            let e = self.entry_mut(s);
            e.level = e.level.max(1);
            e.last = today;
        } else if e.stage.reviewed() {
            self.review(s, grade, today);
        }
    }

    /// Forget `s`'s record (a mistake in the list, or starting over).
    pub fn reset(&mut self, s: u8) {
        self.entries.retain(|e| e.surah != s);
        if self.lesson.map(|l| l.surah) == Some(s) {
            self.lesson = None;
        }
    }

    /// What to do on `today`.
    pub fn plan(&self, today: Option<Day>) -> Plan {
        let mut p = Plan { lesson: self.lesson, ..Plan::default() };
        let Some(t) = today else {
            return p;
        };
        let mut due: Vec<(f32, &Entry)> = Vec::new();
        for s in self.order() {
            let e = self.entries.iter().find(|e| e.surah == s);
            let Some(e) = e else { continue };
            if e.stage.reviewed() && e.last == Some(t) {
                p.done.push(s);
            } else if e.due(t) {
                due.push((e.overdue(t), e));
            }
        }
        // Most overdue first; ties in learning order (stable sort).
        due.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(core::cmp::Ordering::Equal));
        let mut budget = self.budget as i32;
        for (_, e) in due.iter().filter(|(_, e)| e.level <= RECENT_LEVEL).take(2) {
            p.recent.push(e.surah);
            budget -= ayah_count(e.surah) as i32;
        }
        for (_, e) in due.iter().filter(|(_, e)| e.level > RECENT_LEVEL || !p.recent.contains(&e.surah)) {
            if p.recent.contains(&e.surah) {
                continue;
            }
            let n = ayah_count(e.surah) as i32;
            // The first old surah always fits: a long surah must come up
            // some day even when it is longer than the budget.
            if budget - n < 0 && !p.old.is_empty() {
                break;
            }
            p.old.push(e.surah);
            budget -= n;
            if budget <= 0 {
                break;
            }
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

    /// Some hifz work was done on `day`.
    pub fn worked_on(&self, day: Day) -> bool {
        self.days.binary_search(&day).is_ok()
    }

    /// How the goal stands on `today`.
    pub fn goal_status(&self, today: Day) -> Option<GoalStatus> {
        let (start, end) = self.goal?;
        let total: u32 = self.order().map(|s| ayah_count(s) as u32).sum();
        let done = self.memorized().1;
        let span = (end - start).max(1);
        let gone = (today - start).clamp(0, span);
        let expected = (total as i64 * gone as i64 / span as i64) as u32;
        let days_left = end - today;
        let left = total.saturating_sub(done);
        let per_week = if days_left > 0 { left as f32 * 7.0 / days_left as f32 } else { left as f32 };
        Some(GoalStatus { done, total, expected, days_left, per_week })
    }

    /// The next reward not yet earned, and surahs still to go for it.
    pub fn next_reward(&self) -> Option<(&Reward, u16)> {
        let have = self.memorized().0;
        self.rewards.iter().filter(|r| r.at > have).min_by_key(|r| r.at).map(|r| (r, r.at - have))
    }

    /// Rewards earned: the highest one reached, if any.
    pub fn last_reward(&self) -> Option<&Reward> {
        let have = self.memorized().0;
        self.rewards.iter().filter(|r| r.at <= have).max_by_key(|r| r.at)
    }

    /// Write the `key=value` lines of the state file.
    pub fn write(&self, out: &mut String) {
        let opt = |v: Option<i32>| v.map_or(String::from("-"), |v| alloc::format!("{v}"));
        let _ = writeln!(out, "hifz_set={},{},{}", self.first, self.last, if self.downward { "down" } else { "up" });
        let _ = writeln!(out, "hifz_budget={}", self.budget);
        let _ = writeln!(out, "hifz_week={}", self.week_target);
        match self.goal {
            Some((a, b)) => {
                let _ = writeln!(out, "hifz_goal={a},{b}");
            }
            None => {
                let _ = writeln!(out, "hifz_goal=off");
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
            let _ = write!(out, "hifz_surah={},{},{},{},{},{},", e.surah, e.stage.key(), e.learned, e.level, opt(e.last), opt(e.stamped));
            for (i, w) in e.weak.iter().enumerate() {
                let _ = write!(out, "{}{}:{}", if i > 0 { " " } else { "" }, w.ayah, w.word);
            }
            let _ = writeln!(out);
        }
        for r in &self.rewards {
            let _ = writeln!(out, "hifz_reward={},{}", r.at, one_line(&r.text));
        }
        let _ = writeln!(out, "hifz_name={}", one_line(&self.name));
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
            "hifz_budget" => self.budget = v.parse::<u16>().map(|b| b.clamp(5, 300)).unwrap_or(40),
            "hifz_week" => self.week_target = v.parse::<u8>().map(|w| w.clamp(1, 7)).unwrap_or(5),
            "hifz_goal" => {
                let f: Vec<Day> = v.split(',').filter_map(day).collect();
                self.goal = match f[..] {
                    [a, b] if b > a => Some((a, b)),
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
            "hifz_surah" => {
                let f: Vec<&str> = v.splitn(7, ',').collect();
                if let [s, stage, learned, level, last, stamped, weak] = f[..] {
                    let (Ok(s), Some(stage)) = (s.trim().parse::<u8>(), Stage::parse(stage.trim())) else { return true };
                    let n = ayah_count(s);
                    if n == 0 {
                        return true;
                    }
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
                        surah: s,
                        stage,
                        learned: learned.trim().parse::<u16>().unwrap_or(0).min(n),
                        level: level.trim().parse::<u8>().unwrap_or(0).min(MAX_LEVEL),
                        last: day(last),
                        stamped: day(stamped),
                        weak,
                    };
                    *self.entry_mut(s) = e;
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
            _ => return false,
        }
        true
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

    fn read(text: &str) -> Hifz {
        let mut h = Hifz::default();
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                assert!(h.read_key(k, v), "{k} not taken");
            }
        }
        h
    }

    #[test]
    fn ayah_counts_add_up_to_the_quran() {
        assert_eq!((1..=114).map(|s| ayah_count(s) as u32).sum::<u32>(), 6236);
        let juz_amma: u32 = (78..=114).map(|s| ayah_count(s) as u32).sum();
        assert_eq!(juz_amma, 564);
        assert_eq!((ayah_count(1), ayah_count(2), ayah_count(114), ayah_count(0), ayah_count(115)), (7, 286, 6, 0, 0));
    }

    #[test]
    fn order_runs_from_an_nas_back_by_default() {
        let h = Hifz::default();
        let o: Vec<u8> = h.order().collect();
        assert_eq!((o[0], o[1], *o.last().unwrap(), o.len()), (114, 113, 78, 37));
        assert_eq!(h.next_new(), Some(114));
        let up = Hifz { downward: false, ..Hifz::default() };
        assert_eq!(up.next_new(), Some(78));
    }

    #[test]
    fn a_lesson_learned_to_the_end_makes_the_surah_ready() {
        let mut h = Hifz::default();
        h.set_lesson(113, 1, 3, Some(D));
        assert_eq!(h.entry(113).stage, Stage::Learning);
        assert_eq!(h.next_new(), Some(113));
        h.lesson_learned(Some(D));
        assert_eq!((h.entry(113).stage, h.entry(113).learned), (Stage::Learning, 3));
        h.set_lesson(113, 4, 5, Some(D + 1));
        h.lesson_learned(Some(D + 1));
        assert_eq!(h.entry(113).stage, Stage::Ready);
        assert_eq!(h.entry(113).last, Some(D + 1));
        assert!(h.lesson.is_none());
        assert_eq!(h.days, vec![D, D + 1]);
    }

    #[test]
    fn only_a_stamp_makes_a_surah_memorized() {
        let mut h = Hifz::default();
        h.mark_ready(114, Some(D));
        assert_eq!(h.entry(114).stage, Stage::Ready);
        assert_eq!(h.memorized(), (0, 0));
        h.listened(114, &[WordRef { ayah: 4, word: 1 }], true, Some(D + 1));
        let e = h.entry(114);
        assert_eq!((e.stage, e.stamped, e.level), (Stage::Memorized, Some(D + 1), 1));
        assert_eq!(e.weak, vec![WordRef { ayah: 4, word: 1 }]);
        assert_eq!(h.memorized(), (1, 6));
    }

    #[test]
    fn grades_move_the_ladder() {
        let mut h = Hifz::default();
        h.mark_ready(112, Some(D));
        h.review(112, Grade::Good, Some(D + 1));
        h.review(112, Grade::Good, Some(D + 3));
        assert_eq!(h.entry(112).level, 2);
        h.review(112, Grade::Shaky, Some(D + 7));
        assert_eq!(h.entry(112).level, 2);
        h.review(112, Grade::Forgot, Some(D + 8));
        assert_eq!(h.entry(112).level, 0);
        for i in 0..20 {
            h.review(112, Grade::Good, Some(D + 10 + i));
        }
        assert_eq!(h.entry(112).level, MAX_LEVEL);
        // Praying with it refreshes without a step up.
        h.review(112, Grade::Forgot, Some(D + 40));
        h.prayed(112, Some(D + 45));
        assert_eq!((h.entry(112).level, h.entry(112).last), (0, Some(D + 45)));
        // A surah not yet practised in full is not reviewed.
        h.review(100, Grade::Good, Some(D));
        assert_eq!(h.entry(100).stage, Stage::New);
    }

    #[test]
    fn mistakes_grade_a_listening_session() {
        assert_eq!(Grade::from_mistakes(0), Grade::Good);
        assert_eq!(Grade::from_mistakes(2), Grade::Shaky);
        assert_eq!(Grade::from_mistakes(3), Grade::Forgot);
        let mut h = Hifz::default();
        h.mark_ready(110, Some(D));
        h.listened(110, &[], true, Some(D));
        h.listened(110, &[WordRef { ayah: 1, word: 0 }; 3], false, Some(D + 2));
        // The same word three times is one weak word, and three mistakes
        // send the surah to the bottom.
        assert_eq!(h.entry(110).weak.len(), 1);
        assert_eq!(h.entry(110).level, 0);
        assert_eq!(h.entry(110).stage, Stage::Memorized);
    }

    #[test]
    fn a_surah_left_alone_fades() {
        let mut e = Entry { surah: 114, stage: Stage::Memorized, level: 3, last: Some(D), ..Entry::default() };
        assert_eq!(e.interval(), 7);
        assert_eq!(e.shade(Some(D + 3)), Some(Shade::Fresh));
        assert_eq!(e.shade(Some(D + 6)), Some(Shade::Good));
        assert_eq!(e.shade(Some(D + 7)), Some(Shade::Good));
        assert!(e.due(D + 7));
        assert_eq!(e.shade(Some(D + 14)), Some(Shade::Due));
        assert_eq!(e.shade(Some(D + 15)), Some(Shade::Faded));
        assert_eq!(e.shade(None), Some(Shade::Fresh));
        e.stage = Stage::Learning;
        assert_eq!(e.shade(Some(D)), None);
    }

    #[test]
    fn the_plan_puts_recent_surahs_first_and_keeps_to_the_budget() {
        let mut h = Hifz { budget: 20, ..Hifz::default() };
        // Old, solid surahs, all overdue by different amounts.
        for (s, level, ago) in [(114, 5, 40), (113, 5, 31), (112, 5, 60), (111, 5, 35), (110, 5, 30)] {
            h.entries.push(Entry { surah: s, stage: Stage::Memorized, learned: ayah_count(s), level, last: Some(D - ago), ..Entry::default() });
        }
        // A recent one, due, and one reviewed today.
        h.entries.push(Entry { surah: 109, stage: Stage::Memorized, level: 1, last: Some(D - 2), ..Entry::default() });
        h.entries.push(Entry { surah: 108, stage: Stage::Ready, level: 0, last: Some(D), ..Entry::default() });
        h.entries.sort_by_key(|e| e.surah);
        h.set_lesson(107, 1, 3, Some(D));
        let p = h.plan(Some(D));
        assert_eq!(p.lesson.map(|l| l.surah), Some(107));
        assert_eq!(p.recent, vec![109]);
        assert_eq!(p.done, vec![108]);
        // 109 (6 ayat) leaves 14: 112 (4, twice overdue) and 114 (6) fit,
        // 111 (5) would pass the budget.
        assert_eq!(p.old, vec![112, 114]);
        assert!(!p.complete());
        assert_eq!(p.ayat(), 16);
        // Without the clock: only the lesson.
        let p = h.plan(None);
        assert!(p.recent.is_empty() && p.old.is_empty() && p.lesson.is_some());
    }

    #[test]
    fn a_long_surah_still_comes_up() {
        let mut h = Hifz { budget: 10, ..Hifz::default() };
        h.entries.push(Entry { surah: 78, stage: Stage::Memorized, level: 4, last: Some(D - 30), ..Entry::default() });
        assert_eq!(h.plan(Some(D)).old, vec![78]);
    }

    #[test]
    fn the_week_shows_days_with_work() {
        let mut h = Hifz::default();
        h.mark_ready(114, Some(D - 6));
        h.review(114, Grade::Good, Some(D - 2));
        h.prayed(114, Some(D));
        assert_eq!(h.week(D), [true, false, false, false, true, false, true]);
        h.note_day(Some(D + DAYS_KEPT));
        assert!(h.days.iter().all(|&d| d > D));
    }

    #[test]
    fn goal_status_measures_the_even_pace() {
        let mut h = Hifz { goal: Some((D, D + 100)), ..Hifz::default() };
        for s in [114, 113, 112] {
            h.entries.push(Entry { surah: s, stage: Stage::Memorized, ..Entry::default() });
        }
        h.entries.sort_by_key(|e| e.surah);
        let g = h.goal_status(D + 10).unwrap();
        assert_eq!((g.done, g.total, g.expected, g.days_left), (15, 564, 56, 90));
        assert!(g.ahead() < 0);
        assert!((g.per_week - 549.0 * 7.0 / 90.0).abs() < 0.01);
        assert!(Hifz::default().goal_status(D).is_none());
    }

    #[test]
    fn rewards_count_memorized_surahs() {
        let mut h = Hifz::default();
        h.rewards.push(Reward { at: 3, text: "Ice cream".into() });
        h.rewards.push(Reward { at: 1, text: "Park".into() });
        assert_eq!(h.next_reward().map(|(r, n)| (r.text.as_str(), n)), Some(("Park", 1)));
        h.entries.push(Entry { surah: 114, stage: Stage::Memorized, ..Entry::default() });
        assert_eq!(h.next_reward().map(|(r, n)| (r.text.as_str(), n)), Some(("Ice cream", 2)));
        assert_eq!(h.last_reward().map(|r| r.text.as_str()), Some("Park"));
    }

    #[test]
    fn state_lines_round_trip() {
        let mut h = Hifz { goal: Some((D, D + 200)), budget: 30, week_target: 4, name: "Yusuf".into(), ..Hifz::default() };
        h.mark_ready(114, Some(D));
        h.listened(114, &[WordRef { ayah: 2, word: 0 }, WordRef { ayah: 5, word: 3 }], true, Some(D + 1));
        h.mark_ready(113, None);
        h.set_lesson(112, 1, 2, Some(D + 2));
        h.rewards.push(Reward { at: 5, text: "Bike ride, with Baba".into() });
        let mut out = String::new();
        h.write(&mut out);
        let back = read(&out);
        assert_eq!(back, h);
        // Unknown keys are not taken; bad values keep the defaults.
        let mut d = Hifz::default();
        assert!(!d.read_key("page", "3"));
        assert!(d.read_key("hifz_surah", "200,memorized,1,1,-,-,"));
        assert!(d.read_key("hifz_lesson", "114,3,99,-"));
        assert!(d.read_key("hifz_set", "90,80,down"));
        assert_eq!(d, Hifz::default());
    }
}
