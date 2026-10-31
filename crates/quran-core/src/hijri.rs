//! The Hijri (Islamic) calendar: Umm al-Qura, and the arithmetical calendar
//! beyond it.
//!
//! Umm al-Qura is Saudi Arabia's civil calendar and the one most printed
//! Hijri dates follow. Its months begin by astronomical criteria at Makkah,
//! which integer math can't reproduce, so the official month lengths for
//! 1343–1500 AH (1924–2077) are carried as a table. Outside it the common
//! arithmetical calendar (tabular, often called the Kuwaiti algorithm) takes
//! over: 30-year cycles of 354- and 355-day years, never far from the moon.
//!
//! A date here is a civil day, midnight to midnight, numbered as in
//! [`crate::time`]; the Islamic day itself begins at the sunset before. Where
//! a month begins with a local sighting of the moon, the date can be a day
//! or two off Umm al-Qura: [`from_days_adjusted`] applies that correction.

use crate::time::days_from_civil;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct HijriDate {
    pub year: u16,
    /// 1..=12
    pub month: u8,
    pub day: u8,
}

/// Month names, plain ASCII (for the device's 5x7 UI font).
pub const MONTHS_EN: [&str; 12] = [
    "Muharram",
    "Safar",
    "Rabi al-Awwal",
    "Rabi al-Akhir",
    "Jumada al-Ula",
    "Jumada al-Akhirah",
    "Rajab",
    "Shaban",
    "Ramadan",
    "Shawwal",
    "Dhu al-Qidah",
    "Dhu al-Hijjah",
];

/// Month names in Arabic, without diacritics.
pub const MONTHS_AR: [&str; 12] =
    ["محرم", "صفر", "ربيع الأول", "ربيع الآخر", "جمادى الأولى", "جمادى الآخرة", "رجب", "شعبان", "رمضان", "شوال", "ذو القعدة", "ذو الحجة"];

// ---------------------------------------------------------------------------
// Umm al-Qura, 1343–1500 AH.
//
// Source: `ummalqura.MONTH_STARTS` in the Python package `hijridate` 2.6.0
// (formerly `hijri-converter`; MIT licence, (c) Mohammed Alshehri), the first
// day of every month from 1 Muharram 1343 to 1 Muharram 1501. hijridate
// takes them from official sources (archived issues of the Umm al-Qura
// newspaper, KACST's calendar data) and keeps their irregularities: eight
// months between 1343 and 1364 AH (1925–1945) have 28 or 31 days, and five
// years 353 or 356. From 1365 AH every month is 29 or 30 days.
//
// One u32 per year holds its twelve month lengths, two bits each, as the
// length minus 28; Muharram is in the top bits (23..22), Dhu al-Hijjah in
// bits 1..0. Read as hex, each digit is two months: 5 = 29, 29; 6 = 29, 30;
// 9 = 30, 29; A = 30, 30. 158 years make 632 bytes, and the year starts
// derived from them at compile time another 318.
// ---------------------------------------------------------------------------

const UQ_FIRST_YEAR: u16 = 1343;
const UQ_YEARS: usize = 158;

/// 1 Muharram 1343 AH.
const UQ_START: i64 = days_from_civil(1924, 8, 1);

#[rustfmt::skip]
const UQ_MONTHS: [u32; UQ_YEARS] = [
    0x9A6A2A, 0x599999, 0x99D8A6, 0x5A6969, 0x5A69A5, 0x999A5C, 0x999A8E, 0x6659A6,
    0x9995A6, 0x999999, 0x9A6696, 0x666999, 0x9999A6, 0x599A59, 0x99999A, 0xA65969,
    0xA99659, 0x99999A, 0x999999, 0x999999, 0x99999A, 0x9998A9, 0x99999A, 0x999999,
    0x999999, 0x99999A, 0x999A69, 0x999999, 0x99666A, 0x66659A, 0x666666, 0x999A5A,
    0x999969, 0x65A999, 0x96669A, 0x999999, 0x666666, 0x999999, 0x9A6599, 0x9A6966,
    0x669999, 0x999999, 0x9A59A9, 0xA5999A, 0x59999A, 0x699999, 0x99999A, 0x999A65,
    0x99999A, 0x59999A, 0x99599A, 0x999969, 0x9A6599, 0x9A9966, 0x669999, 0x999A66,
    0x666669, 0xA6599A, 0x666599, 0xA99966, 0x6A6659, 0x69A996, 0x5A6999, 0x9999A6,
    0x666666, 0x999966, 0x9A6659, 0x9A9996, 0x669A65, 0x969A99, 0x65A69A, 0x5966A6,
    0x6659A6, 0x999966, 0x99A665, 0x99A999, 0x6669A6, 0x659AA6, 0x595AA6, 0x9656A6,
    0x999666, 0x9A6599, 0x9A6699, 0x6669A6, 0x599A69, 0x965A9A, 0x65969A, 0x696666,
    0x699996, 0x6A6665, 0x9A6999, 0x6669A5, 0x9999A6, 0x666666, 0x9A5996, 0x9A9659,
    0x9A9996, 0x66A665, 0x99A699, 0x666699, 0x99999A, 0x669666, 0x6A6596, 0x6A6965,
    0x9A9999, 0x669A66, 0x599A69, 0x996669, 0xA65999, 0xA99666, 0x6A5999, 0x6A6666,
    0x5A6699, 0x9666A6, 0x65969A, 0x9965A6, 0xA65969, 0xA6665A, 0x669999, 0x9999A6,
    0x659A69, 0x99666A, 0x66596A, 0x999666, 0x9A6599, 0x9A6666, 0x5A69A5, 0x9699A9,
    0x659A69, 0x999669, 0x9A6599, 0xA69966, 0x66A659, 0x66A696, 0x59A6A5, 0x9669A6,
    0x6599A6, 0x696666, 0x69A659, 0x9A6996, 0x5A6A65, 0x969A69, 0x65A66A, 0x59999A,
    0x66659A, 0x699966, 0x6A6659, 0x9A6996, 0x66699A, 0x5999A6, 0x9665A6, 0xA59666,
    0xA66599, 0xA99966, 0x69A599, 0x99A666, 0x666669, 0xA5966A,
];

/// Days from `UQ_START` to 1 Muharram of each tabulated year, and of 1501.
const UQ_YEAR_STARTS: [u16; UQ_YEARS + 1] = year_starts();

/// 1 Muharram 1501, the first day after the table.
const UQ_END: i64 = UQ_START + UQ_YEAR_STARTS[UQ_YEARS] as i64;

/// Length of `month` (1..=12) of the table's year `year` (0 = 1343).
const fn uq_month_len(year: usize, month: u8) -> u8 {
    28 + ((UQ_MONTHS[year] >> (2 * (12 - month as u32))) & 3) as u8
}

const fn year_starts() -> [u16; UQ_YEARS + 1] {
    let mut starts = [0; UQ_YEARS + 1];
    let mut y = 0;
    while y < UQ_YEARS {
        let mut len = 0;
        let mut m = 1;
        while m <= 12 {
            len += uq_month_len(y, m) as u16;
            m += 1;
        }
        starts[y + 1] = starts[y] + len;
        y += 1;
    }
    starts
}

// ---------------------------------------------------------------------------
// The arithmetical calendar.
//
// Months alternate 30 and 29 days, Dhu al-Hijjah taking 30 in the leap years
// 2, 5, 7, 10, 13, 16, 18, 21, 24, 26 and 29 of each 30-year cycle. The epoch,
// 1 Muharram 1 AH, is Friday 16 July 622 Julian (19 July 622 proleptic
// Gregorian, Julian day 1948439.5): the "civil" epoch, as in `convertdate`
// and ICU's islamic-civil, rather than the astronomical Thursday before.
//
// It puts 1 Muharram 1343 a day after Umm al-Qura does, so where the two
// meet, Dhu al-Hijjah 1342 is cut to 28 days; on 1 Muharram 1501 they agree.
// ---------------------------------------------------------------------------

/// 1 Muharram 1 AH.
const TAB_EPOCH: i64 = days_from_civil(622, 7, 19);

/// 1 Muharram of `year` (≥ 1).
const fn tab_year_start(year: i64) -> i64 {
    TAB_EPOCH + 354 * (year - 1) + (3 + 11 * year).div_euclid(30)
}

const fn tab_month_start(year: i64, month: u8) -> i64 {
    tab_year_start(year) + 29 * (month as i64 - 1) + month as i64 / 2
}

/// The last day a `u16` year can hold.
const TAB_LAST: i64 = tab_year_start(u16::MAX as i64 + 1) - 1;

fn tab_from_days(days: i64) -> HijriDate {
    // There is no Hijri date before 1 AH: its first day stands in.
    let days = days.clamp(TAB_EPOCH, TAB_LAST);
    let year = (30 * (days - TAB_EPOCH) + 10_646).div_euclid(10_631);
    let month = ((11 * (days - tab_year_start(year)) + 330) / 325) as u8;
    HijriDate { year: year as u16, month, day: (days - tab_month_start(year, month) + 1) as u8 }
}

// ---------------------------------------------------------------------------

/// First day of `month` (1..=12) of `year` (≥ 1).
fn month_start(year: i64, month: u8) -> i64 {
    let i = year - UQ_FIRST_YEAR as i64;
    if !(0..UQ_YEARS as i64).contains(&i) {
        return tab_month_start(year, month);
    }
    let i = i as usize;
    let before: i64 = (1..month).map(|m| uq_month_len(i, m) as i64).sum();
    UQ_START + UQ_YEAR_STARTS[i] as i64 + before
}

/// True when `days` falls inside the tabulated Umm al-Qura range
/// (1924-08-01 to 2077-11-16).
pub fn is_umm_al_qura(days: i64) -> bool {
    (UQ_START..UQ_END).contains(&days)
}

/// Hijri date of the civil day `days` (days since 1970-01-01 as
/// time::days_from_civil): the Umm al-Qura calendar where tabulated, the
/// arithmetical (tabular, Kuwaiti) calendar outside that range. Days before
/// 1 Muharram 1 AH give that day.
pub fn from_days(days: i64) -> HijriDate {
    if !is_umm_al_qura(days) {
        return tab_from_days(days);
    }
    let offset = (days - UQ_START) as u16;
    let year = UQ_YEAR_STARTS.partition_point(|&s| s <= offset) - 1;
    let mut day = offset - UQ_YEAR_STARTS[year];
    let mut month = 1;
    while day >= uq_month_len(year, month) as u16 {
        day -= uq_month_len(year, month) as u16;
        month += 1;
    }
    HijriDate { year: UQ_FIRST_YEAR + year as u16, month, day: day as u8 + 1 }
}

/// from_days(days + adjust): a local moon-sighting correction of a day or
/// two either way (adjust in -3..=3; beyond that it is clamped).
pub fn from_days_adjusted(days: i64, adjust: i8) -> HijriDate {
    from_days(days.saturating_add(adjust.clamp(-3, 3) as i64))
}

/// Inverse of from_days; None for an invalid date (month out of range, day
/// past the month's length).
pub fn to_days(h: HijriDate) -> Option<i64> {
    (h.day >= 1 && h.day <= month_length(h.year, h.month)).then(|| month_start(h.year as i64, h.month) + h.day as i64 - 1)
}

/// 29 or 30, except in the table's irregular months of 1343–1364 AH and
/// in Dhu al-Hijjah 1342 (see above); 0 for no such month.
pub fn month_length(year: u16, month: u8) -> u8 {
    if year == 0 || !(1..=12).contains(&month) {
        return 0;
    }
    let year = year as i64;
    let next = if month == 12 { month_start(year + 1, 1) } else { month_start(year, month + 1) };
    (next - month_start(year, month)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::civil_from_days;
    use alloc::vec::Vec;

    fn h(year: u16, month: u8, day: u8) -> HijriDate {
        HijriDate { year, month, day }
    }

    /// The day after `d`, from month_length alone.
    fn succ(d: HijriDate) -> HijriDate {
        if d.day < month_length(d.year, d.month) {
            h(d.year, d.month, d.day + 1)
        } else if d.month < 12 {
            h(d.year, d.month + 1, 1)
        } else {
            h(d.year + 1, 1, 1)
        }
    }

    fn tab_is_leap(year: i64) -> bool {
        (14 + 11 * year).rem_euclid(30) < 11
    }

    /// Month lengths from hijridate's `MONTH_STARTS`, a digit each (8 = 28,
    /// 9 = 29, 0 = 30, 1 = 31), a group per year from 1343 AH.
    #[rustfmt::skip]
    const UQ_LENGTHS: &[&str] = &[
        "090090008000 990909090909 090919080090 990090099009 990090090099 090909009918 090909000810 909099090090",
        "090909990090 090909090909 090090900990 909090090909 090909090090 990909009909 090909090900 009099099009",
        "000909909909 090909090900 090909090909 090909090909 090909090900 090909080009 090909090900 090909090909",
        "090909090909 090909090900 090909009009 090909090909 090990909000 909090990900 909090909090 090909009900",
        "090909099009 909900090909 099090900900 090909090909 909090909090 090909090909 090090990909 090090099090",
        "909009090909 090909090909 090099090009 009909090900 990909090900 900909090909 090909090900 090909009099",
        "090909090900 990909090900 090999090900 090909099009 090090990909 090009099090 909009090909 090909009090",
        "909090909009 009099090900 909090990909 000909099090 900090909909 900900090990 990090090909 090909090090",
        "909090909090 090909099090 090090909909 090009090990 909009009099 099009000909 909900900900 990990900090",
        "909099090090 090909099090 090900909099 090900090909 909090090090 909909000090 990999000090 099099900090",
        "090909909090 090090990909 090090900909 909090090090 990909009009 099099000900 909909900900 900990909090",
        "900909090990 900090909099 090090090909 909090090099 090909090090 909090909090 090099090990 090009909909",
        "090009090990 909000909099 090900900909 909090900909 090909090900 909009909090 900090990990 900090099099",
        "090009090909 909009009090 990909009009 090990909009 009099090909 000909909090 900099090909 900090909090",
        "990090900909 099090900090 909909900900 090990990090 009099099009 009090909900 909009090909 090909090090",
        "909909009009 090990909000 909099099000 090909909090 090090990909 090090909090 990090090099 099009090009",
        "909909009009 090909909009 090090990909 009009099090 909000909909 909000900990 990900900099 099090090090",
        "909909090090 900990909090 900900909909 090090090990 990090009099 099009009009 909900909000 990909090900",
        "909090990900 900909099090 900090909909 090090090990 909090090900 990909090090 099090990090 009909909090",
        "009090990909 000909099090 900900990909 090900909090 909090909009 009909909000",
    ];

    #[test]
    fn table_matches_hijridate_month_starts() {
        let mut start = days_from_civil(1924, 8, 1);
        let mut year = UQ_FIRST_YEAR;
        for group in UQ_LENGTHS.iter().flat_map(|l| l.split(' ')) {
            assert_eq!(group.len(), 12);
            for (month, c) in (1..).zip(group.bytes()) {
                let len = match c {
                    b'8' => 28,
                    b'9' => 29,
                    b'0' => 30,
                    _ => 31,
                };
                assert!(is_umm_al_qura(start));
                assert_eq!(to_days(h(year, month, 1)), Some(start), "{year}-{month}");
                assert_eq!(from_days(start), h(year, month, 1));
                assert_eq!(month_length(year, month), len, "{year}-{month}");
                assert_eq!(from_days(start + len as i64 - 1), h(year, month, len));
                start += len as i64;
            }
            year += 1;
        }
        assert_eq!((year, start), (1501, days_from_civil(2077, 11, 17)));
        assert_eq!(UQ_END, start);
        assert!(!is_umm_al_qura(UQ_START - 1) && !is_umm_al_qura(UQ_END));
    }

    /// hijridate's Hijri day of the month for every 23rd day from 1937-01-01
    /// (18 Shawwal 1355) to 2077-11-16, a character each ('1'..'9', then
    /// 'A'..'U' for 10..30). Every month is longer than the 23-day step, so
    /// the month moves on exactly when the day goes down.
    #[rustfmt::skip]
    const SAMPLED: &[&str] = &[
        "IB5SLF92PJC6TMF93QJD6TNGA3QKD7UNHA3QJC6TMGA3QKE7UNHA3QJD6TNHA4RLE81OIB5SLF82PIC5SLE81OIB5SLF82PIC5SM",
        "F92PJC6TMG93QJD6TNGA3QKD7UNG93QJD6TNGB4RKD7UNHA4RKE71OHB4RKD7UNHA4RKE71OHB4RLE81OIB5SLF82PIC5SMF92PJ",
        "C6TMF82PIC5SMF82PIB5SLF82PIC5SMF92PJC6TMGA3QKD7UNG93QJD6TNGA4RKE7UNHA4RKE71OHB4RLE71OHB4RLE71OIB4RKE",
        "71OHB4RLF81OIC5SMG92PIC5SMF92PJD6TNGA3QJD6TMF92PJC6TMG93QJD7UNHA4RKE71OHB4RKE71OHB4RLE81OIB5SLE81OIC",
        "5SMF92PJC5SMF82PJC6TMG93QJC6TMG93QJD6TNGA3QKD7UNHA4RKE7UNHB4RLE7UNHA3QKE71OHB4RLE71OIB5SLF82PIC5SLF8",
        "1OIB5SLF82PIC5SMF92PJC6TMG92PIC5SMF92PIC5SMG93QJD6TNGA3QKD6TNHA4RKE71OHB4RKD7UNHB5SLF82PIB4RLE81OIB5",
        "SMF82PIC5SLF82PJC6TMG93QJC5SMF93QJD6TNGA3QJD6TNGA3QKD7UNHA4RKD7UNHA4RKE71OHB4RLE71OHA4RKE81OIB5SLE81",
        "OIB5SLF92PJC6TMF82PIC5SMG93QJD6TMF92PJC6TNGA4RKD7UNG93QJD7UNHB4RKE7UNHA4RKE71OHB4RLE81OHB4RLE81OIB5S",
        "LF82PIB5SLF82PIC6TMG92PJC5SMF92PJD6TNGA3QJC6TMG93QKD7UNHA3QKD6TNGA4RKE81OHB4RKD7UNHB4RLF81OIB4RLE71O",
        "IB5SMF92PIB5SLF82PIC6TMG92PJC5SMF92PJC6TNGA3QJD6TNG93QJD6TNHA4RKE7UNGA3QKD71OHB4RLE71OHA4RKE71OIB5SL",
        "E7UNHA4RLE82PJC5SLE81OHB5SLF93QJC5SMF82PIC5SMG93QJD6TMG92PJC6TNGA3QKD7UNGA3QKD6TNGA4RKE71OHA4RKD7UNH",
        "B4RLE81OHB4RKE71OIB5SMF81OIB4RLE82PIC6TMF92PIC5SLF92PJC6TMG93QJC6TMG93QJD7UNHA3QJD6TNGA3QKE71OHA4RKD",
        "7UNHA4RLE81OIB4RLE71OIB5SLF82PIC5SLF82PIC5SMF92PJC6TMF92PIC6TMG93QKD6TNG92PJD6TNHA4RKE7UNGA3QKD71OHB",
        "4RLE7UNHA4RKE81OIB5SLE81OHB4RLF82PIC5SMF82PIC5SMF92PJC6TMG92PJC6TMF93QJD6TNGA3QJC6TMGA3QKE71OHA3QKD6",
        "TNHA4RLE81OHA4RKE71OHB5SLF81OIB4RLE81OIC5SMF92PIC5SLF82PIC6TMG93QJC6TMF92PJD6TNGA3QKD6TMG93QKD7UNHA4",
        "RKD6TNHA4RKE71OIB4RKE71OHB4RLE82PIB5SLF81OIB5SLF92PJC6TMF82PIC5SMG93QKD6TNG92PJC6TNGA4RKD7UNG93QJD7U",
        "NHB4RKE7UNHA4RKE71OIB4RLE81OHB4RLE81OIB5SLF82PIC5SLF82PIC6TMG92PJC5SMF92PJD6TNGA3QJC6TMG93QKD71OHA3Q",
        "JD6TNGA4RKE71OHA4RKD7UNHB4RLE81OIB4RLE81OIB5SLF92PIC5SLF81OIC5SMG92PJC6TMF82PJC6TNGA3QJD6TMG93QJD6TN",
        "HA4RKD7UNHA3QKD71OHB4RLE71OHA4RKE81OIB5SLF81OHB4RLF82PJC6TMF82PIB5SMF93QJD6TMG92PIC6TMGA3QKD6TNG93QJ",
        "D6TNHA4RKE7UNHA4RKD71OHB4RLE81OIB4RLE71OHB5SLF82PIB5SLE81OIC5SMG92PJC5SLF82PJC6TNG93QJC6TMF93QJD7UNG",
        "A3QKD6TMGA3QKD7UNHA4RKD7UNHA4RKE81OIB4RLE71OHB4RLF82PIC5SLE81OIB5SMF92PJC5SMF82PIC6TMG93QJD6TMG93QJC",
        "6TNGA3QKD7UNGA3QJD7UNHA4RLE71OHA3QKE71OIB5SLF81OHB4RLE82PIC5SMF81OIB5SLF92PJC6TMF92PIC6TMG93QJD6TNG9",
        "3QJD6TNGA3QKD7UNHA4RKD7UNGA4RKE81OIB4R",
    ];

    #[test]
    fn sampled_days_match_hijridate() {
        assert_eq!(SAMPLED.iter().map(|s| s.len()).sum::<usize>(), 2238);
        let mut days = days_from_civil(1937, 1, 1);
        let mut want = h(1355, 10, 18);
        for (i, c) in SAMPLED.iter().flat_map(|s| s.bytes()).enumerate() {
            let day = if c <= b'9' { c - b'0' } else { c - b'A' + 10 };
            if i > 0 && day < want.day {
                want = if want.month < 12 { h(want.year, want.month + 1, day) } else { h(want.year + 1, 1, day) };
            } else if i > 0 {
                assert_eq!(day, want.day + 23, "{:?}", civil_from_days(days));
                want.day = day;
            }
            assert_eq!(from_days(days), want, "{:?}", civil_from_days(days));
            assert_eq!(to_days(want), Some(days));
            days += 23;
        }
        // The samples run to the table's last day.
        assert!(days - 23 < UQ_END && days >= UQ_END);
    }

    #[test]
    fn known_dates() {
        extern crate std;
        let today = from_days(days_from_civil(2026, 10, 30));
        let (en, ar) = (MONTHS_EN[today.month as usize - 1], MONTHS_AR[today.month as usize - 1]);
        std::println!("2026-10-30 is {} {en} {} AH ({} {ar} {})", today.day, today.year, today.day, today.year);
        assert_eq!(today, h(1448, 5, 19));
        // From hijridate 2.6.0.
        for ((y, m, d), hijri) in [
            ((2026, 2, 18), h(1447, 9, 1)),
            ((2026, 3, 20), h(1447, 10, 1)),
            ((2026, 5, 27), h(1447, 12, 10)),
            ((2026, 6, 16), h(1448, 1, 1)),
            ((2000, 1, 1), h(1420, 9, 24)),
            ((1937, 3, 14), h(1356, 1, 1)),
            ((1924, 8, 1), h(1343, 1, 1)),
            ((2077, 11, 16), h(1500, 12, 30)),
        ] {
            let days = days_from_civil(y, m, d);
            assert_eq!(from_days(days), hijri, "{y}-{m}-{d}");
            assert_eq!(to_days(hijri), Some(days));
        }
        assert_eq!((MONTHS_EN[8], MONTHS_AR[8]), ("Ramadan", "رمضان"));
        assert!(MONTHS_EN.iter().all(|m| m.is_ascii()));
    }

    #[test]
    fn every_day_round_trips() {
        // The table and thirty years either side, over both seams; and, as
        // the arithmetical calendar repeats every 30 years (10,631 days), two
        // cycles from its epoch and two up to the last u16 year's end.
        let cycles = 2 * 10_631;
        for range in [UQ_START - 11_000..UQ_END + 11_000, TAB_EPOCH..TAB_EPOCH + cycles, TAB_LAST - cycles..TAB_LAST + 1] {
            let mut prev = from_days(range.start);
            assert_eq!(to_days(prev), Some(range.start));
            for days in range.start + 1..range.end {
                let d = from_days(days);
                assert_eq!(d, succ(prev), "{:?}", civil_from_days(days));
                assert_eq!(to_days(d), Some(days));
                prev = d;
            }
        }
    }

    #[test]
    fn year_and_month_lengths() {
        // The table's irregular years, and 1342, whose last month the table cuts short.
        let odd = [(1342, 353), (1343, 356), (1344, 353), (1349, 356), (1356, 353), (1401, 353)];
        for year in 1..=3000u16 {
            let len: i64 = (1..=12).map(|m| month_length(year, m) as i64).sum();
            let span = to_days(h(year + 1, 1, 1)).unwrap() - to_days(h(year, 1, 1)).unwrap();
            assert_eq!(len, span, "{year}");
            match odd.iter().find(|o| o.0 == year) {
                Some(&(_, want)) => assert_eq!(len, want, "{year}"),
                None if (1343..=1500).contains(&year) => assert!(len == 354 || len == 355, "{year}: {len}"),
                None => assert_eq!(len, 354 + tab_is_leap(year as i64) as i64, "{year}"),
            }
            for month in 1..=12 {
                let n = month_length(year, month);
                assert!(n == 29 || n == 30 || (1342..=1364).contains(&year), "{year}-{month}: {n}");
            }
        }
        let leaps: Vec<i64> = (1..=30).filter(|&y| tab_is_leap(y)).collect();
        assert_eq!(leaps, [2, 5, 7, 10, 13, 16, 18, 21, 24, 26, 29]);
        assert_eq!(month_length(1342, 12), 28);
        assert_eq!(tab_month_start(1343, 1), UQ_START + 1);
        assert_eq!(tab_month_start(1501, 1), UQ_END);
    }

    #[test]
    fn arithmetical_calendar_matches_convertdate() {
        // convertdate 2.5.1, islamic (epoch JD 1948439.5), outside the table.
        for ((y, m, d), (hy, hm, hd)) in [
            ((622, 7, 19), (1, 1, 1)),
            ((622, 8, 17), (1, 1, 30)),
            ((623, 7, 8), (2, 1, 1)),
            ((910, 6, 7), (297, 9, 20)),
            ((1000, 1, 1), (390, 1, 15)),
            ((1068, 1, 12), (460, 2, 27)),
            ((1083, 9, 12), (476, 4, 20)),
            ((1139, 10, 1), (534, 1, 28)),
            ((1387, 4, 24), (789, 3, 26)),
            ((1500, 6, 15), (905, 11, 8)),
            ((1900, 1, 1), (1317, 8, 28)),
            ((1924, 7, 1), (1342, 11, 28)),
            ((1924, 7, 31), (1342, 12, 28)),
            ((2077, 11, 17), (1501, 1, 1)),
            ((2077, 12, 31), (1501, 2, 15)),
            ((2100, 1, 1), (1523, 10, 19)),
            ((2500, 3, 1), (1936, 3, 29)),
            ((2754, 5, 24), (2198, 4, 9)),
            ((3000, 1, 1), (2451, 6, 3)),
            ((3072, 10, 23), (2526, 6, 18)),
            ((3103, 2, 10), (2557, 9, 11)),
            ((3303, 8, 15), (2764, 5, 10)),
            ((3693, 8, 13), (3166, 4, 28)),
            ((3742, 9, 6), (3216, 11, 23)),
            ((3826, 5, 21), (3303, 3, 1)),
            ((4152, 12, 17), (3639, 10, 7)),
            ((4290, 12, 12), (3781, 12, 26)),
            ((4662, 5, 16), (4164, 10, 23)),
            ((4700, 12, 31), (4204, 8, 15)),
        ] {
            let days = days_from_civil(y, m, d);
            assert!(!is_umm_al_qura(days));
            assert_eq!(from_days(days), h(hy, hm, hd), "{y}-{m}-{d}");
            assert_eq!(to_days(h(hy, hm, hd)), Some(days));
        }
    }

    #[test]
    fn invalid_dates_and_far_days() {
        let short = (1..=12).find(|&m| month_length(1447, m) == 29).unwrap();
        for bad in [h(1447, 0, 1), h(1447, 13, 1), h(1447, 1, 0), h(1447, short, 30), h(1447, 1, 31), h(0, 1, 1), h(1342, 12, 29)] {
            assert_eq!(to_days(bad), None, "{bad:?}");
        }
        assert_eq!((month_length(1447, 0), month_length(1447, 13), month_length(0, 1)), (0, 0, 0));
        // Before 1 AH the first day stands in; far ahead the dates run on to
        // the end of the u16 years.
        assert_eq!(to_days(h(1, 1, 1)), Some(days_from_civil(622, 7, 19)));
        for days in [TAB_EPOCH - 1, -1_000_000, i64::MIN] {
            assert_eq!(from_days(days), h(1, 1, 1));
        }
        assert_eq!(from_days(i64::MAX), h(u16::MAX, 12, 29));
        assert_eq!(to_days(h(u16::MAX, 12, 29)), Some(TAB_LAST));
        for days in (TAB_EPOCH..=1_000_000).step_by(997) {
            assert_eq!(to_days(from_days(days)), Some(days));
        }
        // A sighting correction moves the day, by three at most.
        let d = days_from_civil(2026, 10, 30);
        assert_eq!((from_days_adjusted(d, 1), from_days_adjusted(d, -2)), (h(1448, 5, 20), h(1448, 5, 17)));
        assert_eq!((from_days_adjusted(d, 100), from_days_adjusted(d, i8::MIN)), (from_days(d + 3), from_days(d - 3)));
        assert_eq!(from_days_adjusted(i64::MAX, 3), h(u16::MAX, 12, 29));
    }
}
