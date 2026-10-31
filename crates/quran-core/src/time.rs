//! Civil time: Gregorian dates, Unix time and POSIX TZ rules.
//!
//! A device keeps UTC (from its clock chip or the network) and a POSIX TZ
//! string for local time, such as `MST7MDT,M3.2.0,M11.1.0`: the format of the
//! `TZ` environment variable and of the last line of a TZif file. There is no
//! tz database on the device. The string holds the zone's current yearly
//! rule, which is all a clock needs; [`crate::tzdb`] has the strings the user
//! picks from.
//!
//! Dates are proleptic Gregorian, days count from 1970-01-01 and Unix time
//! has no leap seconds. Everything is integer math on the stack, cheap enough
//! to run every minute on the microcontroller.

/// Seconds since 1970-01-01T00:00:00Z.
pub type Unix = i64;

const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: i32,
    /// 1..=12
    pub month: u8,
    /// 1..=31
    pub day: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTime {
    pub date: Date,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// 0 = Sunday … 6 = Saturday
    pub weekday: u8,
}

pub const WEEKDAYS_EN: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub const WEEKDAYS_AR: [&str; 7] = ["الأحد", "الاثنين", "الثلاثاء", "الأربعاء", "الخميس", "الجمعة", "السبت"];
pub const MONTHS_EN: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

pub fn is_leap(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Days in `month` (1..=12) of `year`; 0 for a month out of range.
pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// algorithm), exact for every `i32` year.
pub const fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    // Count 400-year eras from 0000-03-01, so that the leap day ends a year.
    let y = year as i64 - (month <= 2) as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Day counts beyond the `i32` years are clamped to them.
const MIN_DAYS: i64 = days_from_civil(i32::MIN, 1, 1);
const MAX_DAYS: i64 = days_from_civil(i32::MAX, 12, 31);

/// The date `days` after 1970-01-01, the inverse of [`days_from_civil`].
pub fn civil_from_days(days: i64) -> Date {
    let z = days.clamp(MIN_DAYS, MAX_DAYS) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    let year = era * 400 + yoe + (month <= 2) as i64;
    Date { year: year as i32, month, day: (doy - (153 * mp + 2) / 5 + 1) as u8 }
}

/// 0 = Sunday.
pub fn weekday_from_days(days: i64) -> u8 {
    // 1970-01-01 was a Thursday.
    ((days.rem_euclid(7) + 4) % 7) as u8
}

/// Floor division of `t` into whole days since 1970-01-01 (correct for negative t).
pub fn days_of(t: Unix) -> i64 {
    t.div_euclid(DAY)
}

/// Break a Unix time down (UTC). For local time pass `t + offset`.
pub fn datetime(t: Unix) -> DateTime {
    let days = days_of(t);
    let secs = t.rem_euclid(DAY) as u32;
    DateTime {
        date: civil_from_days(days),
        hour: (secs / 3600) as u8,
        minute: (secs / 60 % 60) as u8,
        second: (secs % 60) as u8,
        weekday: weekday_from_days(days),
    }
}

// ---------------------------------------------------------------------------
// POSIX TZ strings.
// ---------------------------------------------------------------------------

/// Longest zone name kept; tzdata's are at most six characters.
const NAME_MAX: usize = 8;

/// A zone name ("MST", "+0330") stored inline, so that [`Tz`] is `Copy`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Name {
    len: u8,
    bytes: [u8; NAME_MAX],
}

impl Name {
    const NONE: Name = Name { len: 0, bytes: [0; NAME_MAX] };
    const UTC: Name = Name { len: 3, bytes: *b"UTC\0\0\0\0\0" };

    /// None unless 3..=NAME_MAX bytes (POSIX asks for at least three).
    fn new(s: &[u8]) -> Option<Name> {
        if s.len() < 3 || s.len() > NAME_MAX {
            return None;
        }
        let mut bytes = [0; NAME_MAX];
        bytes[..s.len()].copy_from_slice(s);
        Some(Name { len: s.len() as u8, bytes })
    }

    fn as_str(&self) -> &str {
        // Only ASCII gets in (see `Parser::name`).
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self.as_str(), f)
    }
}

/// The day of the year a rule falls on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleDay {
    /// `Jn`: day n of the year (1..=365), February 29 never counted.
    Julian(u16),
    /// `n`: zero-based day of the year (0..=365), February 29 counted.
    Ordinal(u16),
    /// `Mm.w.d`: weekday d (0 = Sunday) of week w (1..=5, 5 = the last) of month m.
    Weekday { month: u8, week: u8, weekday: u8 },
}

impl RuleDay {
    /// Days since 1970-01-01 of the rule's day in `year`.
    fn days(self, year: i32) -> i64 {
        match self {
            RuleDay::Julian(n) => days_from_civil(year, 1, 1) + n as i64 - 1 + (n >= 60 && is_leap(year)) as i64,
            RuleDay::Ordinal(n) => days_from_civil(year, 1, 1) + n as i64,
            RuleDay::Weekday { month, week, weekday } => {
                let first = days_from_civil(year, month, 1);
                let mut day = (weekday + 7 - weekday_from_days(first)) % 7 + 7 * (week - 1);
                if day >= days_in_month(year, month) {
                    day -= 7;
                }
                first + day as i64
            }
        }
    }
}

/// A change into or out of daylight time: a day and a local time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rule {
    day: RuleDay,
    /// Seconds after local midnight, -167..=167 h (RFC 8536).
    time: i32,
}

impl Rule {
    /// The instant the rule gives in `year`, its time read on a clock
    /// `offset` seconds east of UTC.
    fn at(self, year: i32, offset: i32) -> Unix {
        self.day.days(year) * DAY + self.time as i64 - offset as i64
    }
}

/// glibc's rules for a daylight name given without any: the US ones since 2007.
const US_RULES: [Rule; 2] = [
    Rule { day: RuleDay::Weekday { month: 3, week: 2, weekday: 0 }, time: 2 * 3600 },
    Rule { day: RuleDay::Weekday { month: 11, week: 1, weekday: 0 }, time: 2 * 3600 },
];

/// Rules are evaluated within about ±35 million years, so years can't overflow.
const T_LIMIT: Unix = 1 << 50;

/// A parsed POSIX TZ rule string (the TZ environment variable format, as in
/// the last line of TZif v2+ files), e.g. `CET-1CEST,M3.5.0,M10.5.0/3` or
/// `<+0330>-3:30`:
///
/// ```text
/// std offset [dst [offset] [,start[/time],end[/time]]]
/// ```
///
/// - A name is three or more letters, or `<...>` holding letters, digits,
///   `+` and `-`; up to eight characters.
/// - An offset is `[+-]hh[:mm[:ss]]` *west* of UTC, hours 0..=24. Daylight
///   time defaults to an hour ahead of standard time.
/// - A daylight name without rules gets the US ones, `M3.2.0,M11.1.0` (as
///   glibc does).
/// - A rule's day is `Jn` (1..=365, February 29 never counted), `n` (0..=365,
///   counted) or `Mm.w.d` (weekday d of week w of month m; Sunday is 0 and
///   week 5 the last). Its time defaults to 02:00 and may run from -167 to
///   167 hours (RFC 8536), as in `M3.5.0/-1` or `M3.4.4/26`. The start time
///   is read on the standard clock, the end time on the daylight one.
///
/// Daylight time runs from a year's start to its end, or to the next year's
/// end when the end comes first in the year (the southern hemisphere). Spans
/// that meet join up, so `EST5EDT,0/0,J365/25` is daylight time all year, as
/// RFC 8536 has it; a start and end at the same instant give none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tz {
    std_name: Name,
    dst_name: Name,
    /// Seconds east of UTC.
    std_off: i32,
    dst_off: i32,
    /// Daylight time's start and end; None for a zone without it.
    rules: Option<[Rule; 2]>,
}

impl Default for Tz {
    fn default() -> Self {
        Tz::UTC
    }
}

impl Tz {
    pub const UTC: Tz = Tz { std_name: Name::UTC, dst_name: Name::NONE, std_off: 0, dst_off: 0, rules: None };

    /// None for anything malformed (never panics on any input).
    pub fn parse(s: &str) -> Option<Tz> {
        let mut p = Parser { s: s.as_bytes(), i: 0 };
        let std_name = p.name()?;
        let std_off = -p.offset(24)?;
        if p.done() {
            return Some(Tz { std_name, dst_name: Name::NONE, std_off, dst_off: std_off, rules: None });
        }
        let dst_name = p.name()?;
        let dst_off = if p.done() || p.peek() == Some(b',') { std_off + 3600 } else { -p.offset(24)? };
        let rules = if p.done() {
            US_RULES
        } else {
            p.expect(b',')?;
            let start = p.rule()?;
            p.expect(b',')?;
            [start, p.rule()?]
        };
        p.done().then_some(Tz { std_name, dst_name, std_off, dst_off, rules: Some(rules) })
    }

    /// Standard time's offset, seconds east of UTC.
    pub fn std_offset(&self) -> i32 {
        self.std_off
    }

    /// Seconds EAST of UTC in effect at `t` (POSIX strings count the other
    /// way: "MST7" is UTC-7, -25200), and whether it is daylight time.
    pub fn offset_at(&self, t: Unix) -> (i32, bool) {
        if self.is_dst(t) {
            (self.dst_off, true)
        } else {
            (self.std_off, false)
        }
    }

    /// Local wall-clock time at `t`.
    pub fn local(&self, t: Unix) -> DateTime {
        datetime(t.saturating_add(self.offset_at(t).0 as i64))
    }

    /// Abbreviation in effect at `t`: "MST"/"MDT", or for quoted forms the
    /// text inside <>, e.g. "+0330", "-03".
    pub fn abbr_at(&self, t: Unix) -> &str {
        if self.is_dst(t) {
            self.dst_name.as_str()
        } else {
            self.std_name.as_str()
        }
    }

    /// First instant strictly after `t` at which the offset changes (or
    /// daylight time starts or ends at an unchanged offset), if one occurs
    /// within the next 400 days.
    pub fn next_transition(&self, t: Unix) -> Option<Unix> {
        let [start, end] = self.rules?;
        if !(-T_LIMIT..=T_LIMIT).contains(&t) {
            return None;
        }
        // Every rule instant from the year before t's to three years after,
        // in order; the first that changes anything is the one.
        let year = civil_from_days(days_of(t)).year;
        let mut at = [0; 10];
        for (i, y) in (year - 1..=year + 3).enumerate() {
            at[2 * i] = start.at(y, self.std_off);
            at[2 * i + 1] = end.at(y, self.dst_off);
        }
        at.sort_unstable();
        at.into_iter().filter(|&c| c > t && c - t <= 400 * DAY).find(|&c| self.is_dst(c) != self.is_dst(c - 1))
    }

    fn is_dst(&self, t: Unix) -> bool {
        let Some([start, end]) = self.rules else { return false };
        let t = t.clamp(-T_LIMIT, T_LIMIT);
        // A year's rules fall within about a week of that year (times are at
        // most 167 h), so only the spans starting from two years before t's
        // year to the year after can hold t.
        let year = civil_from_days(days_of(t)).year;
        (year - 2..=year + 1).any(|y| {
            let on = start.at(y, self.std_off);
            let mut off = end.at(y, self.dst_off);
            if off < on {
                off = end.at(y + 1, self.dst_off);
            }
            on <= t && t < off
        })
    }
}

/// Byte cursor over a TZ string.
struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn done(&self) -> bool {
        self.i >= self.s.len()
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        self.i += hit as usize;
        hit
    }

    fn expect(&mut self, c: u8) -> Option<()> {
        self.eat(c).then_some(())
    }

    /// One to `digits` decimal digits.
    fn number(&mut self, digits: usize) -> Option<u32> {
        let start = self.i;
        let mut n = 0;
        while self.i - start < digits {
            let Some(c @ b'0'..=b'9') = self.peek() else { break };
            n = n * 10 + (c - b'0') as u32;
            self.i += 1;
        }
        (self.i > start).then_some(n)
    }

    /// `abc` (letters) or `<...>` (letters, digits, `+`, `-`).
    fn name(&mut self) -> Option<Name> {
        let quoted = self.eat(b'<');
        let start = self.i;
        let ok = |c: u8| c.is_ascii_alphabetic() || (quoted && (c.is_ascii_digit() || c == b'+' || c == b'-'));
        while self.peek().is_some_and(ok) {
            self.i += 1;
        }
        let name = &self.s[start..self.i];
        if quoted {
            self.expect(b'>')?;
        }
        Name::new(name)
    }

    /// `[+-]hh[:mm[:ss]]` in seconds, hours up to `max_hours`.
    fn offset(&mut self, max_hours: u32) -> Option<i32> {
        let negative = self.eat(b'-');
        if !negative {
            self.eat(b'+');
        }
        let hours = self.number(if max_hours > 99 { 3 } else { 2 }).filter(|&h| h <= max_hours)?;
        let mut secs = hours * 3600;
        if self.eat(b':') {
            secs += self.sixty()? * 60;
            if self.eat(b':') {
                secs += self.sixty()?;
            }
        }
        let secs = secs as i32;
        Some(if negative { -secs } else { secs })
    }

    /// Minutes or seconds, 0..=59.
    fn sixty(&mut self) -> Option<u32> {
        self.number(2).filter(|&n| n < 60)
    }

    /// `Jn`, `n` or `Mm.w.d`, then an optional `/time`.
    fn rule(&mut self) -> Option<Rule> {
        let day = if self.eat(b'J') {
            RuleDay::Julian(self.number(3).filter(|n| (1..=365).contains(n))? as u16)
        } else if self.eat(b'M') {
            let month = self.number(2).filter(|m| (1..=12).contains(m))? as u8;
            self.expect(b'.')?;
            let week = self.number(1).filter(|w| (1..=5).contains(w))? as u8;
            self.expect(b'.')?;
            let weekday = self.number(1).filter(|&d| d <= 6)? as u8;
            RuleDay::Weekday { month, week, weekday }
        } else {
            RuleDay::Ordinal(self.number(3).filter(|&n| n <= 365)? as u16)
        };
        let time = if self.eat(b'/') { self.offset(167)? } else { 2 * 3600 };
        Some(Rule { day, time })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;

    fn ymd(year: i32, month: u8, day: u8) -> Date {
        Date { year, month, day }
    }

    /// Unix time of a UTC date and hour.
    fn utc(year: i32, month: u8, day: u8, hour: i64) -> Unix {
        days_from_civil(year, month, day) * DAY + hour * 3600
    }

    #[test]
    fn leap_years_and_month_lengths() {
        for (year, leap) in [
            (1600, true),
            (1700, false),
            (1900, false),
            (2000, true),
            (2023, false),
            (2024, true),
            (2100, false),
            (2400, true),
            (0, true),
            (-1, false),
            (-4, true),
            (-100, false),
        ] {
            assert_eq!(is_leap(year), leap, "{year}");
            assert_eq!(days_in_month(year, 2), if leap { 29 } else { 28 }, "{year}");
        }
        let lengths: Vec<u8> = (1..=12).map(|m| days_in_month(2023, m)).collect();
        assert_eq!(lengths, [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]);
        assert_eq!((days_in_month(2024, 0), days_in_month(2024, 13)), (0, 0));
    }

    #[test]
    fn known_days_and_weekdays() {
        // From Python's datetime.
        for ((y, m, d), days, weekday) in [
            ((1970, 1, 1), 0, 4),
            ((1969, 12, 31), -1, 3),
            ((2000, 3, 1), 11_017, 3),
            ((1900, 1, 1), -25_567, 1),
            ((2024, 2, 29), 19_782, 4),
            ((2026, 10, 30), 20_756, 5),
            ((2100, 3, 1), 47_541, 1),
            ((1, 1, 1), -719_162, 1),
            ((622, 7, 19), -492_148, 5),
            ((9999, 12, 31), 2_932_896, 5),
        ] {
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
            assert_eq!(civil_from_days(days), ymd(y, m, d));
            assert_eq!(weekday_from_days(days), weekday, "{y}-{m}-{d}");
        }
        // Year 0 (1 BC) is a leap year; the ends of the i32 years round-trip
        // and anything beyond is clamped to them.
        assert_eq!(days_from_civil(0, 3, 1) - days_from_civil(0, 2, 28), 2);
        for (y, m, d) in [(i32::MIN, 1, 1), (i32::MAX, 12, 31), (-1, 12, 31)] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), ymd(y, m, d));
        }
        assert_eq!(civil_from_days(i64::MAX), ymd(i32::MAX, 12, 31));
        assert_eq!(civil_from_days(i64::MIN), ymd(i32::MIN, 1, 1));
        assert_eq!((weekday_from_days(i64::MAX), weekday_from_days(i64::MIN)), (4, 3));
    }

    #[test]
    fn four_centuries_day_by_day() {
        // 1770 to 2170: every day follows the one before and round-trips.
        let first = days_from_civil(1770, 1, 1);
        let mut prev = civil_from_days(first - 1);
        assert_eq!(prev, ymd(1769, 12, 31));
        for n in first..=days_from_civil(2170, 12, 31) {
            let want = if prev.day < days_in_month(prev.year, prev.month) {
                ymd(prev.year, prev.month, prev.day + 1)
            } else if prev.month < 12 {
                ymd(prev.year, prev.month + 1, 1)
            } else {
                ymd(prev.year + 1, 1, 1)
            };
            let d = civil_from_days(n);
            assert_eq!(d, want);
            assert_eq!(days_from_civil(d.year, d.month, d.day), n);
            assert_eq!(weekday_from_days(n), (weekday_from_days(n - 1) + 1) % 7);
            prev = d;
        }
    }

    #[test]
    fn unix_breakdown() {
        let at = |t| {
            let d = datetime(t);
            (d.date.year, d.date.month, d.date.day, d.hour, d.minute, d.second, d.weekday)
        };
        assert_eq!(at(0), (1970, 1, 1, 0, 0, 0, 4));
        assert_eq!(at(-1), (1969, 12, 31, 23, 59, 59, 3));
        assert_eq!(at(951_825_599), (2000, 2, 29, 11, 59, 59, 2));
        assert_eq!(at(1_793_363_696), (2026, 10, 30, 12, 34, 56, 5));
        assert_eq!(at(4_102_444_799), (2099, 12, 31, 23, 59, 59, 4));
        assert_eq!([days_of(-1), days_of(-DAY), days_of(-DAY - 1), days_of(DAY - 1), days_of(DAY)], [-1, -1, -2, 0, 1]);
        assert_eq!(at(i64::MAX).0, i32::MAX);
        assert_eq!(at(i64::MIN).0, i32::MIN);
        assert_eq!((WEEKDAYS_EN[5], WEEKDAYS_AR[5], MONTHS_EN[9]), ("Friday", "الجمعة", "October"));
    }

    /// The date a TZ string's start rule gives in `year`.
    fn rule_day(rule: &str, year: i32) -> Date {
        let tz = Tz::parse(&format!("AAA3BBB,{rule},J1")).unwrap();
        civil_from_days(tz.rules.unwrap()[0].day.days(year))
    }

    #[test]
    fn parses_the_grammar() {
        let (jan, july) = (utc(2024, 1, 15, 12), utc(2024, 7, 1, 12));
        // A daylight name alone: an hour ahead, on the US rules.
        let est = Tz::parse("EST5EDT").unwrap();
        assert_eq!(Tz::parse("EST+5EDT4,M3.2.0/2,M11.1.0/02:00:00"), Some(est));
        assert_eq!((est.offset_at(jan), est.offset_at(july)), ((-18_000, false), (-14_400, true)));
        assert_eq!((est.abbr_at(jan), est.abbr_at(july)), ("EST", "EDT"));
        // Fixed zones: quoted names, minutes and seconds, the limits.
        for (s, offset, name) in [
            ("UTC0", 0, "UTC"),
            ("<+0330>-3:30", 12_600, "+0330"),
            ("<-03>3", -10_800, "-03"),
            ("<+0545>-05:45", 20_700, "+0545"),
            ("ChST-10", 36_000, "ChST"),
            ("ABC-1:2:3", 3_723, "ABC"),
            ("<A+1>-24:59:59", 89_999, "A+1"),
            ("ABCDEFGH24", -86_400, "ABCDEFGH"),
        ] {
            let tz = Tz::parse(s).unwrap_or_else(|| panic!("{s}"));
            assert_eq!((tz.offset_at(july), tz.abbr_at(july), tz.std_offset()), ((offset, false), name, offset), "{s}");
            assert_eq!(tz.next_transition(july), None);
        }
        assert_eq!(Tz::parse("UTC0"), Some(Tz::UTC));
        assert_eq!(Tz::default().abbr_at(0), "UTC");
        // A daylight offset of its own (Lord Howe Island's half hour).
        let tz = Tz::parse("<+1030>-10:30<+11>-11,M10.1.0,M4.1.0").unwrap();
        assert_eq!((tz.offset_at(jan), tz.offset_at(july)), ((39_600, true), (37_800, false)));
        // Jn never counts February 29, n does, and n = 365 runs into the next
        // year after a common one. Mm.5.d is the month's last weekday d.
        for (rule, year, date) in [
            ("J1", 2024, ymd(2024, 1, 1)),
            ("J59", 2024, ymd(2024, 2, 28)),
            ("J60", 2024, ymd(2024, 3, 1)),
            ("J60", 2025, ymd(2025, 3, 1)),
            ("J365", 2024, ymd(2024, 12, 31)),
            ("0", 2024, ymd(2024, 1, 1)),
            ("59", 2024, ymd(2024, 2, 29)),
            ("59", 2025, ymd(2025, 3, 1)),
            ("365", 2024, ymd(2024, 12, 31)),
            ("365", 2025, ymd(2026, 1, 1)),
            ("M3.2.0", 2024, ymd(2024, 3, 10)),
            ("M3.5.0", 2024, ymd(2024, 3, 31)),
            ("M10.5.0", 2026, ymd(2026, 10, 25)),
            ("M2.5.4", 2024, ymd(2024, 2, 29)),
            ("M2.5.4", 2025, ymd(2025, 2, 27)),
            ("M11.1.0", 2026, ymd(2026, 11, 1)),
            ("M3.4.4", 2026, ymd(2026, 3, 26)),
        ] {
            assert_eq!(rule_day(rule, year), date, "{rule} in {year}");
        }
        // The start time is on the standard clock, the end time on daylight.
        let tz = Tz::parse("AAA3BBB,J60/-1:30,J300/26").unwrap();
        assert_eq!(tz.next_transition(jan), Some(utc(2024, 2, 29, 22) + 1800 + 3 * 3600));
        assert_eq!(tz.next_transition(july), Some(utc(2024, 10, 28, 2) + 2 * 3600));
    }

    #[test]
    fn rejects_malformed() {
        for s in [
            "",
            "UTC",
            "EST",
            "ES5",
            "5",
            "EST+",
            "EST5:",
            "EST5:60",
            "EST5:00:60",
            "EST25",
            "EST123",
            "EST5:0:0:0",
            "EST5EDT,",
            "EST5EDT4,",
            "EST5EDT,M3.2.0",
            "EST5EDT,M3.2.0,",
            "EST5EDT,M3.2.0,M11.1.0,",
            "EST5EDT,M3.2.0,M11.1.0x",
            "EST5EDT,M13.1.0,M11.1.0",
            "EST5EDT,M0.1.0,M11.1.0",
            "EST5EDT,M3.0.0,M11.1.0",
            "EST5EDT,M3.6.0,M11.1.0",
            "EST5EDT,M3.2.7,M11.1.0",
            "EST5EDT,M3.2,M11.1.0",
            "EST5EDT,J0,J365",
            "EST5EDT,J1,J366",
            "EST5EDT,0,366",
            "EST5EDT,M3.2.0/168,M11.1.0",
            "EST5EDT,M3.2.0/-168,M11.1.0",
            "EST5EDT,M3.2.0/,M11.1.0",
            "EST5EDT;M3.2.0,M11.1.0",
            "<+03-3",
            "<+0>0",
            "<+03>",
            "<+03>-3<",
            "<+0:3>-3",
            "<>0",
            "ABCDEFGHI5",
            "<+123456789>0",
            "EST 5",
            " EST5",
            "EST5\n",
            ":America/New_York",
            "\u{c9}ST5",
            "EST5EDT,M3.2.0,M11.1.0\0",
        ] {
            assert_eq!(Tz::parse(s), None, "{s:?}");
        }
    }

    #[test]
    fn southern_and_all_year_daylight_time() {
        // Sydney: daylight time over the new year.
        let syd = Tz::parse("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        assert_eq!(syd.offset_at(utc(2025, 1, 15, 0)), (39_600, true));
        assert_eq!(syd.offset_at(utc(2025, 7, 15, 0)), (36_000, false));
        // RFC 8536's daylight time all year, across new year and leap days.
        let always = Tz::parse("EST5EDT,0/0,J365/25").unwrap();
        for year in 2023..=2029 {
            let new_year = utc(year, 1, 1, 0);
            for t in [new_year - 1, new_year, new_year + 5 * 3600 - 1, new_year + 5 * 3600, utc(year, 3, 1, 4), utc(year, 12, 31, 23)] {
                assert_eq!((always.offset_at(t), always.abbr_at(t)), ((-14_400, true), "EDT"), "{t}");
            }
            assert_eq!(always.next_transition(new_year - 3600), None);
        }
        // Start and end at the same instant: no daylight time at all.
        let never = Tz::parse("EST5EDT,J100/2,J100/3").unwrap();
        let mut t = utc(2024, 1, 1, 0);
        while t < utc(2026, 1, 1, 0) {
            assert_eq!(never.offset_at(t), (-18_000, false));
            t += 3600;
        }
        assert_eq!(never.next_transition(utc(2024, 1, 1, 0)), None);
        // The same rule both ways: the end falls an hour before the start, so
        // daylight time lasts all year but that hour (as in tzcode and zoneinfo).
        let same = Tz::parse("EST5EDT,M3.2.0,M3.2.0").unwrap();
        let start = utc(2025, 3, 9, 7);
        assert_eq!(same.next_transition(utc(2025, 1, 1, 0)), Some(start - 3600));
        assert_eq!(same.next_transition(start - 3600), Some(start));
        assert_eq!(same.next_transition(start), Some(utc(2026, 3, 8, 6)));
        let offsets = [same.offset_at(start - 3601), same.offset_at(start - 1), same.offset_at(start)];
        assert_eq!(offsets, [(-14_400, true), (-18_000, false), (-14_400, true)]);
    }

    /// xorshift64*, enough to pick test cases.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % n
        }
    }

    #[test]
    fn parse_never_panics() {
        let mut rng = Rng(7);
        let alphabet = b"<>+-:,./0123456789JMESTDU";
        let mut buf = [0u8; 24];
        for _ in 0..200_000 {
            let n = rng.below(buf.len() as u64 + 1) as usize;
            for b in &mut buf[..n] {
                *b = alphabet[rng.below(alphabet.len() as u64) as usize];
            }
            if let Some(tz) = Tz::parse(core::str::from_utf8(&buf[..n]).unwrap()) {
                for t in [i64::MIN, -T_LIMIT - 1, 0, 1_800_000_000, i64::MAX] {
                    let _ = (tz.offset_at(t), tz.local(t), tz.abbr_at(t), tz.next_transition(t));
                }
            }
        }
        // Of a full string's prefixes, only those that end a field parse:
        // "<+1245>-1", "<+1245>-12", "<+1245>-12:4", ... "...,M4.1.0/3:4".
        let full = "<+1245>-12:45<+1345>,M9.5.0/2:45,M4.1.0/3:45";
        for i in 0..full.len() {
            assert_eq!(Tz::parse(&full[..i]).is_some(), [9, 10, 12, 13, 20, 39, 41, 43].contains(&i), "{}", &full[..i]);
        }
    }

    #[test]
    fn odd_rules_stay_consistent() {
        // Random valid rules, with far-off times and dates that coincide or
        // run backwards: offset_at gives one of the two offsets, and
        // next_transition is exactly where it next changes.
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..200 {
            let mut rule = || {
                let day = match rng.below(3) {
                    0 => format!("J{}", 1 + rng.below(365)),
                    1 => format!("{}", rng.below(366)),
                    _ => format!("M{}.{}.{}", 1 + rng.below(12), 1 + rng.below(5), rng.below(7)),
                };
                format!("{day}/{}:{:02}", rng.below(335) as i64 - 167, rng.below(60))
            };
            let (start, end) = (rule(), rule());
            let s = format!("AAA{}BBB{},{start},{end}", rng.below(25), rng.below(25));
            let tz = Tz::parse(&s).unwrap_or_else(|| panic!("{s}"));
            for _ in 0..4 {
                let t = utc(2020, 1, 1, 0) + rng.below(20 * 365 * DAY as u64) as i64;
                let now = tz.offset_at(t);
                assert!(now == (tz.std_off, false) || now == (tz.dst_off, true), "{s} at {t}");
                let next = tz.next_transition(t);
                if let Some(c) = next {
                    assert!(c > t && c - t <= 400 * DAY, "{s} at {t}: {c}");
                    assert_eq!(tz.offset_at(c - 1), now, "{s} from {t} to {c}");
                    assert_ne!(tz.offset_at(c), now, "{s} at {c}");
                }
                let mut u = t;
                while u < next.unwrap_or(t + 400 * DAY) {
                    assert_eq!(tz.offset_at(u), now, "{s}: {u} after {t}");
                    u += 7 * 3600 + 1;
                }
            }
        }
    }

    /// A zone as Python's zoneinfo sees it (macOS tzdata 2026d, TZif data
    /// then footer): its states, the first in force at `from`, and every
    /// transition from `from` to 2042-03 (the last year's lookahead), which
    /// alternate between the states. `posix` is the TZif footer; the
    /// generator checked that it alone agrees from `from` on.
    struct Zone {
        name: &'static str,
        posix: &'static str,
        from: Unix,
        states: &'static [(i32, bool, &'static str)],
        /// `strftime("%a %Y-%m-%d %H:%M:%S %Z")` at a few instants.
        wall: &'static [(Unix, &'static str)],
        trans: &'static [Unix],
    }

    #[rustfmt::skip]
    const ZONES: &[Zone] = &[
        Zone {
            name: "America/Edmonton",
            posix: "CST6",
            from: 1793520000,
            states: &[(-21600, false, "CST")],
            wall: &[(1793520000, "Sun 2026-11-01 02:00:00 CST")],
            trans: &[],
        },
        Zone {
            name: "America/Denver",
            posix: "MST7MDT,M3.2.0,M11.1.0",
            from: 1704067200,
            states: &[(-25200, false, "MST"), (-21600, true, "MDT")],
            wall: &[(1710061199, "Sun 2024-03-10 01:59:59 MST"), (1710061200, "Sun 2024-03-10 03:00:00 MDT")],
            trans: &[
                1710061200, 1730620800, 1741510800, 1762070400, 1772960400, 1793520000, 1805014800, 1825574400,
                1836464400, 1857024000, 1867914000, 1888473600, 1899363600, 1919923200, 1930813200, 1951372800,
                1962867600, 1983427200, 1994317200, 2014876800, 2025766800, 2046326400, 2057216400, 2077776000,
                2088666000, 2109225600, 2120115600, 2140675200, 2152170000, 2172729600, 2183619600, 2204179200,
                2215069200, 2235628800, 2246518800, 2267078400,
            ],
        },
        Zone {
            name: "America/New_York",
            posix: "EST5EDT,M3.2.0,M11.1.0",
            from: 1704067200,
            states: &[(-18000, false, "EST"), (-14400, true, "EDT")],
            wall: &[(1710053999, "Sun 2024-03-10 01:59:59 EST"), (1710054000, "Sun 2024-03-10 03:00:00 EDT")],
            trans: &[
                1710054000, 1730613600, 1741503600, 1762063200, 1772953200, 1793512800, 1805007600, 1825567200,
                1836457200, 1857016800, 1867906800, 1888466400, 1899356400, 1919916000, 1930806000, 1951365600,
                1962860400, 1983420000, 1994310000, 2014869600, 2025759600, 2046319200, 2057209200, 2077768800,
                2088658800, 2109218400, 2120108400, 2140668000, 2152162800, 2172722400, 2183612400, 2204172000,
                2215062000, 2235621600, 2246511600, 2267071200,
            ],
        },
        Zone {
            name: "America/St_Johns",
            posix: "NST3:30NDT,M3.2.0,M11.1.0",
            from: 1704067200,
            states: &[(-12600, false, "NST"), (-9000, true, "NDT")],
            wall: &[(1710048599, "Sun 2024-03-10 01:59:59 NST"), (1710048600, "Sun 2024-03-10 03:00:00 NDT")],
            trans: &[
                1710048600, 1730608200, 1741498200, 1762057800, 1772947800, 1793507400, 1805002200, 1825561800,
                1836451800, 1857011400, 1867901400, 1888461000, 1899351000, 1919910600, 1930800600, 1951360200,
                1962855000, 1983414600, 1994304600, 2014864200, 2025754200, 2046313800, 2057203800, 2077763400,
                2088653400, 2109213000, 2120103000, 2140662600, 2152157400, 2172717000, 2183607000, 2204166600,
                2215056600, 2235616200, 2246506200, 2267065800,
            ],
        },
        Zone {
            name: "America/Nuuk",
            posix: "<-02>2<-01>,M3.5.0/-1,M10.5.0/0",
            from: 1704067200,
            states: &[(-7200, false, "-02"), (-3600, true, "-01")],
            wall: &[(1711846799, "Sat 2024-03-30 22:59:59 -02"), (1711846800, "Sun 2024-03-31 00:00:00 -01")],
            trans: &[
                1711846800, 1729990800, 1743296400, 1761440400, 1774746000, 1792890000, 1806195600, 1824944400,
                1837645200, 1856394000, 1869094800, 1887843600, 1901149200, 1919293200, 1932598800, 1950742800,
                1964048400, 1982797200, 1995498000, 2014246800, 2026947600, 2045696400, 2058397200, 2077146000,
                2090451600, 2108595600, 2121901200, 2140045200, 2153350800, 2172099600, 2184800400, 2203549200,
                2216250000, 2234998800, 2248304400, 2266448400,
            ],
        },
        Zone {
            name: "America/Santiago",
            posix: "<-04>4<-03>,M9.1.6/24,M4.1.6/24",
            from: 1704067200,
            states: &[(-10800, true, "-03"), (-14400, false, "-04")],
            wall: &[(1712458799, "Sat 2024-04-06 23:59:59 -03"), (1712458800, "Sat 2024-04-06 23:00:00 -04")],
            trans: &[
                1712458800, 1725768000, 1743908400, 1757217600, 1775358000, 1788667200, 1806807600, 1820116800,
                1838257200, 1851566400, 1870311600, 1883016000, 1901761200, 1915070400, 1933210800, 1946520000,
                1964660400, 1977969600, 1996110000, 2009419200, 2027559600, 2040868800, 2059614000, 2072318400,
                2091063600, 2104372800, 2122513200, 2135822400, 2153962800, 2167272000, 2185412400, 2198721600,
                2217466800, 2230171200, 2248916400, 2262225600,
            ],
        },
        Zone {
            name: "Europe/London",
            posix: "GMT0BST,M3.5.0/1,M10.5.0",
            from: 1704067200,
            states: &[(0, false, "GMT"), (3600, true, "BST")],
            wall: &[(1711846799, "Sun 2024-03-31 00:59:59 GMT"), (1711846800, "Sun 2024-03-31 02:00:00 BST")],
            trans: &[
                1711846800, 1729990800, 1743296400, 1761440400, 1774746000, 1792890000, 1806195600, 1824944400,
                1837645200, 1856394000, 1869094800, 1887843600, 1901149200, 1919293200, 1932598800, 1950742800,
                1964048400, 1982797200, 1995498000, 2014246800, 2026947600, 2045696400, 2058397200, 2077146000,
                2090451600, 2108595600, 2121901200, 2140045200, 2153350800, 2172099600, 2184800400, 2203549200,
                2216250000, 2234998800, 2248304400, 2266448400,
            ],
        },
        Zone {
            name: "Europe/Berlin",
            posix: "CET-1CEST,M3.5.0,M10.5.0/3",
            from: 1704067200,
            states: &[(3600, false, "CET"), (7200, true, "CEST")],
            wall: &[(1711846799, "Sun 2024-03-31 01:59:59 CET"), (1711846800, "Sun 2024-03-31 03:00:00 CEST")],
            trans: &[
                1711846800, 1729990800, 1743296400, 1761440400, 1774746000, 1792890000, 1806195600, 1824944400,
                1837645200, 1856394000, 1869094800, 1887843600, 1901149200, 1919293200, 1932598800, 1950742800,
                1964048400, 1982797200, 1995498000, 2014246800, 2026947600, 2045696400, 2058397200, 2077146000,
                2090451600, 2108595600, 2121901200, 2140045200, 2153350800, 2172099600, 2184800400, 2203549200,
                2216250000, 2234998800, 2248304400, 2266448400,
            ],
        },
        Zone {
            name: "Africa/Cairo",
            posix: "EET-2EEST,M4.5.5/0,M10.5.4/24",
            from: 1704067200,
            states: &[(7200, false, "EET"), (10800, true, "EEST")],
            wall: &[(1714082399, "Thu 2024-04-25 23:59:59 EET"), (1714082400, "Fri 2024-04-26 01:00:00 EEST")],
            trans: &[
                1714082400, 1730408400, 1745532000, 1761858000, 1776981600, 1793307600, 1809036000, 1824757200,
                1840485600, 1856206800, 1871935200, 1887656400, 1903384800, 1919710800, 1934834400, 1951160400,
                1966888800, 1982610000, 1998338400, 2014059600, 2029788000, 2045509200, 2061237600, 2076958800,
                2092687200, 2109013200, 2124136800, 2140462800, 2156191200, 2171912400, 2187640800, 2203362000,
                2219090400, 2234811600, 2250540000, 2266866000,
            ],
        },
        Zone {
            name: "Asia/Jerusalem",
            posix: "IST-2IDT,M3.4.4/26,M10.5.0",
            from: 1704067200,
            states: &[(7200, false, "IST"), (10800, true, "IDT")],
            wall: &[(1711670399, "Fri 2024-03-29 01:59:59 IST"), (1711670400, "Fri 2024-03-29 03:00:00 IDT")],
            trans: &[
                1711670400, 1729983600, 1743120000, 1761433200, 1774569600, 1792882800, 1806019200, 1824937200,
                1837468800, 1856386800, 1868918400, 1887836400, 1900972800, 1919286000, 1932422400, 1950735600,
                1963872000, 1982790000, 1995321600, 2014239600, 2026771200, 2045689200, 2058220800, 2077138800,
                2090275200, 2108588400, 2121724800, 2140038000, 2153174400, 2172092400, 2184624000, 2203542000,
                2216073600, 2234991600, 2248128000, 2266441200,
            ],
        },
        Zone {
            name: "Asia/Riyadh",
            posix: "<+03>-3",
            from: 1704067200,
            states: &[(10800, false, "+03")],
            wall: &[(1704067200, "Mon 2024-01-01 03:00:00 +03")],
            trans: &[],
        },
        Zone {
            name: "Asia/Tehran",
            posix: "<+0330>-3:30",
            from: 1704067200,
            states: &[(12600, false, "+0330")],
            wall: &[(1704067200, "Mon 2024-01-01 03:30:00 +0330")],
            trans: &[],
        },
        Zone {
            name: "Asia/Kolkata",
            posix: "IST-5:30",
            from: 1704067200,
            states: &[(19800, false, "IST")],
            wall: &[(1704067200, "Mon 2024-01-01 05:30:00 IST")],
            trans: &[],
        },
        Zone {
            name: "Asia/Kathmandu",
            posix: "<+0545>-5:45",
            from: 1704067200,
            states: &[(20700, false, "+0545")],
            wall: &[(1704067200, "Mon 2024-01-01 05:45:00 +0545")],
            trans: &[],
        },
        Zone {
            name: "Australia/Sydney",
            posix: "AEST-10AEDT,M10.1.0,M4.1.0/3",
            from: 1704067200,
            states: &[(39600, true, "AEDT"), (36000, false, "AEST")],
            wall: &[(1712419199, "Sun 2024-04-07 02:59:59 AEDT"), (1712419200, "Sun 2024-04-07 02:00:00 AEST")],
            trans: &[
                1712419200, 1728144000, 1743868800, 1759593600, 1775318400, 1791043200, 1806768000, 1822492800,
                1838217600, 1853942400, 1869667200, 1885996800, 1901721600, 1917446400, 1933171200, 1948896000,
                1964620800, 1980345600, 1996070400, 2011795200, 2027520000, 2043244800, 2058969600, 2075299200,
                2091024000, 2106748800, 2122473600, 2138198400, 2153923200, 2169648000, 2185372800, 2201097600,
                2216822400, 2233152000, 2248876800, 2264601600,
            ],
        },
        Zone {
            name: "Australia/Lord_Howe",
            posix: "<+1030>-10:30<+11>-11,M10.1.0,M4.1.0",
            from: 1704067200,
            states: &[(39600, true, "+11"), (37800, false, "+1030")],
            wall: &[(1712415599, "Sun 2024-04-07 01:59:59 +11"), (1712415600, "Sun 2024-04-07 01:30:00 +1030")],
            trans: &[
                1712415600, 1728142200, 1743865200, 1759591800, 1775314800, 1791041400, 1806764400, 1822491000,
                1838214000, 1853940600, 1869663600, 1885995000, 1901718000, 1917444600, 1933167600, 1948894200,
                1964617200, 1980343800, 1996066800, 2011793400, 2027516400, 2043243000, 2058966000, 2075297400,
                2091020400, 2106747000, 2122470000, 2138196600, 2153919600, 2169646200, 2185369200, 2201095800,
                2216818800, 2233150200, 2248873200, 2264599800,
            ],
        },
        Zone {
            name: "Pacific/Chatham",
            posix: "<+1245>-12:45<+1345>,M9.5.0/2:45,M4.1.0/3:45",
            from: 1704067200,
            states: &[(49500, true, "+1345"), (45900, false, "+1245")],
            wall: &[(1712411999, "Sun 2024-04-07 03:44:59 +1345"), (1712412000, "Sun 2024-04-07 02:45:00 +1245")],
            trans: &[
                1712412000, 1727532000, 1743861600, 1758981600, 1775311200, 1790431200, 1806760800, 1821880800,
                1838210400, 1853330400, 1869660000, 1885384800, 1901714400, 1916834400, 1933164000, 1948284000,
                1964613600, 1979733600, 1996063200, 2011183200, 2027512800, 2042632800, 2058962400, 2074687200,
                2091016800, 2106136800, 2122466400, 2137586400, 2153916000, 2169036000, 2185365600, 2200485600,
                2216815200, 2232540000, 2248869600, 2263989600,
            ],
        },
        Zone {
            name: "UTC",
            posix: "UTC0",
            from: 1704067200,
            states: &[(0, false, "UTC")],
            wall: &[(1704067200, "Mon 2024-01-01 00:00:00 UTC")],
            trans: &[],
        },
    ];

    fn wall(tz: &Tz, t: Unix) -> String {
        let l = tz.local(t);
        let d = l.date;
        let day = &WEEKDAYS_EN[l.weekday as usize][..3];
        format!("{day} {:04}-{:02}-{:02} {:02}:{:02}:{:02} {}", d.year, d.month, d.day, l.hour, l.minute, l.second, tz.abbr_at(t))
    }

    #[test]
    fn zones_match_zoneinfo() {
        // Instants are tested up to 2041-01-01.
        const END: Unix = 2_240_611_200;
        for z in ZONES {
            let tz = Tz::parse(z.posix).unwrap_or_else(|| panic!("{}: {}", z.name, z.posix));
            let check = |t: Unix| {
                let n = z.trans.partition_point(|&x| x <= t);
                let (offset, dst, abbr) = z.states[n % z.states.len()];
                assert_eq!(tz.offset_at(t), (offset, dst), "{} at {t}", z.name);
                assert_eq!(tz.abbr_at(t), abbr, "{} at {t}", z.name);
                let l = tz.local(t);
                let days = days_from_civil(l.date.year, l.date.month, l.date.day);
                let secs = l.hour as i64 * 3600 + l.minute as i64 * 60 + l.second as i64;
                assert_eq!(days * DAY + secs, t + offset as i64, "{} local time at {t}", z.name);
                assert_eq!(l.weekday, weekday_from_days(days));
                let next = z.trans.get(n).copied().filter(|&x| x - t <= 400 * DAY);
                assert_eq!(tz.next_transition(t), next, "{} after {t}", z.name);
            };
            for &x in z.trans.iter().filter(|&&x| x < END) {
                (x - 1..=x + 1).for_each(check);
            }
            (z.from..END).step_by(3 * DAY as usize + 3607).for_each(check);
            for &(t, s) in z.wall {
                assert_eq!(wall(&tz, t), s, "{}", z.name);
            }
        }
    }
}
