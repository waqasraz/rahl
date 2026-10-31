//! Curated time zones for the settings screen.
//!
//! A device has no tz database: the user picks a row here and the device
//! keeps its POSIX TZ string (see [`crate::time::Tz`]). The rows cover every
//! standard offset in use, with particular care for Muslim-majority
//! countries and the cities of the diaspora. A label names a few cities on
//! the zone's time, in ASCII for the 5x7 UI font; the settings list shows
//! the offset in front of it ("UTC-06:00  Calgary, Edmonton").
//!
//! Each string is the last line (the footer) of the zone's TZif file in
//! tzdata 2026d as macOS ships it: the "rearguard" build, in which daylight
//! time is always the summer one (Dublin is `GMT0IST,...`, not Irish time
//! with negative daylight time). Refresh them from a newer tzdata when a
//! country changes its rules.
//!
//! A POSIX string holds one yearly rule, so it describes a zone only from
//! its last rule change on. In 2026d that covers the future exactly for
//! every row but these:
//!
//! - Gaza and Hebron: tzdata predicts that daylight time will pause for
//!   Ramadan whenever the month falls in summer, from October 2036 until
//!   2086. No POSIX string can say that; the one here is right until then.
//! - Calgary, Edmonton and Vancouver stop changing their clocks on
//!   2026-11-01 and stay on UTC-6 ("CST") and UTC-7 ("MST"). The strings
//!   already give the right offset; until that day only the name differs
//!   (MDT, PDT).
//! - Casablanca: Morocco went back to UTC+0 all year on 2026-09-20. Its rule
//!   before (UTC+1, with a month at UTC+0 each Ramadan) was another that no
//!   POSIX string could express; `<+00>0` now does.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Zone {
    /// IANA id, e.g. "America/Edmonton".
    pub id: &'static str,
    /// The cities: ASCII, at most 26 characters.
    pub label: &'static str,
    /// For [`crate::time::Tz::parse`].
    pub posix: &'static str,
}

const fn z(id: &'static str, label: &'static str, posix: &'static str) -> Zone {
    Zone { id, label, posix }
}

/// Sorted by the zone's current standard UTC offset (west to east), then label.
#[rustfmt::skip]
pub static ZONES: &[Zone] = &[
    // UTC-11:00
    z("Pacific/Pago_Pago", "Pago Pago", "SST11"),
    // UTC-10:00
    z("Pacific/Honolulu", "Honolulu", "HST10"),
    // UTC-09:30
    z("Pacific/Marquesas", "Marquesas Islands", "<-0930>9:30"),
    // UTC-09:00
    z("America/Anchorage", "Anchorage", "AKST9AKDT,M3.2.0,M11.1.0"),
    // UTC-08:00
    z("America/Los_Angeles", "Los Angeles, Seattle", "PST8PDT,M3.2.0,M11.1.0"),
    // UTC-07:00
    z("America/Denver", "Denver, Salt Lake City", "MST7MDT,M3.2.0,M11.1.0"),
    z("America/Phoenix", "Phoenix", "MST7"),
    z("America/Vancouver", "Vancouver", "MST7"),
    // UTC-06:00
    z("America/Edmonton", "Calgary, Edmonton", "CST6"),
    z("America/Chicago", "Chicago, Houston, Winnipeg", "CST6CDT,M3.2.0,M11.1.0"),
    z("America/Mexico_City", "Mexico City", "CST6"),
    z("America/Regina", "Regina, Saskatoon", "CST6"),
    // UTC-05:00
    z("America/Bogota", "Bogota, Lima, Quito", "<-05>5"),
    z("America/New_York", "New York, Washington", "EST5EDT,M3.2.0,M11.1.0"),
    z("America/Toronto", "Toronto, Montreal, Ottawa", "EST5EDT,M3.2.0,M11.1.0"),
    // UTC-04:00
    z("America/Caracas", "Caracas", "<-04>4"),
    z("America/Halifax", "Halifax", "AST4ADT,M3.2.0,M11.1.0"),
    z("America/Santiago", "Santiago", "<-04>4<-03>,M9.1.6/24,M4.1.6/24"),
    // UTC-03:30
    z("America/St_Johns", "St. John's", "NST3:30NDT,M3.2.0,M11.1.0"),
    // UTC-03:00
    z("America/Asuncion", "Asuncion", "<-03>3"),
    z("America/Argentina/Buenos_Aires", "Buenos Aires, Montevideo", "<-03>3"),
    z("America/Sao_Paulo", "Sao Paulo, Rio de Janeiro", "<-03>3"),
    // UTC-02:00
    z("America/Nuuk", "Nuuk", "<-02>2<-01>,M3.5.0/-1,M10.5.0/0"),
    // UTC-01:00
    z("Atlantic/Azores", "Azores", "<-01>1<+00>,M3.5.0/0,M10.5.0/1"),
    z("Atlantic/Cape_Verde", "Praia", "<-01>1"),
    // UTC+00:00
    z("Africa/Abidjan", "Abidjan, Accra", "GMT0"),
    z("Africa/Casablanca", "Casablanca, Rabat", "<+00>0"),
    z("Africa/Dakar", "Dakar, Nouakchott, Bamako", "GMT0"),
    z("Europe/Dublin", "Dublin", "GMT0IST,M3.5.0/1,M10.5.0"),
    z("Europe/Lisbon", "Lisbon", "WET0WEST,M3.5.0/1,M10.5.0"),
    z("Europe/London", "London", "GMT0BST,M3.5.0/1,M10.5.0"),
    z("UTC", "UTC", "UTC0"),
    // UTC+01:00
    z("Africa/Algiers", "Algiers", "CET-1"),
    z("Europe/Belgrade", "Belgrade, Pristina", "CET-1CEST,M3.5.0,M10.5.0/3"),
    z("Europe/Berlin", "Berlin, Vienna, Copenhagen", "CET-1CEST,M3.5.0,M10.5.0/3"),
    z("Africa/Lagos", "Lagos, Abuja, Niamey", "WAT-1"),
    z("Europe/Madrid", "Madrid, Rome", "CET-1CEST,M3.5.0,M10.5.0/3"),
    z("Africa/Ndjamena", "N'Djamena", "WAT-1"),
    z("Europe/Paris", "Paris, Brussels, Amsterdam", "CET-1CEST,M3.5.0,M10.5.0/3"),
    z("Europe/Sarajevo", "Sarajevo, Zagreb, Skopje", "CET-1CEST,M3.5.0,M10.5.0/3"),
    z("Europe/Stockholm", "Stockholm, Oslo", "CET-1CEST,M3.5.0,M10.5.0/3"),
    z("Europe/Tirane", "Tirana", "CET-1CEST,M3.5.0,M10.5.0/3"),
    z("Africa/Tunis", "Tunis", "CET-1"),
    z("Europe/Warsaw", "Warsaw, Prague, Budapest", "CET-1CEST,M3.5.0,M10.5.0/3"),
    // UTC+02:00
    z("Europe/Athens", "Athens, Bucharest, Sofia", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    z("Asia/Beirut", "Beirut", "EET-2EEST,M3.5.0/0,M10.5.0/0"),
    z("Africa/Cairo", "Cairo", "EET-2EEST,M4.5.5/0,M10.5.4/24"),
    z("Asia/Gaza", "Gaza", "EET-2EEST,M3.4.4/50,M10.4.4/50"),
    z("Asia/Hebron", "Hebron, Ramallah", "EET-2EEST,M3.4.4/50,M10.4.4/50"),
    z("Europe/Helsinki", "Helsinki, Kyiv, Riga", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    z("Asia/Jerusalem", "Jerusalem", "IST-2IDT,M3.4.4/26,M10.5.0"),
    z("Africa/Johannesburg", "Johannesburg, Cape Town", "SAST-2"),
    z("Africa/Khartoum", "Khartoum", "CAT-2"),
    z("Africa/Tripoli", "Tripoli", "EET-2"),
    // UTC+03:00
    z("Africa/Addis_Ababa", "Addis Ababa, Djibouti", "EAT-3"),
    z("Asia/Amman", "Amman", "<+03>-3"),
    z("Asia/Baghdad", "Baghdad", "<+03>-3"),
    z("Asia/Damascus", "Damascus", "<+03>-3"),
    z("Africa/Dar_es_Salaam", "Dar es Salaam, Zanzibar", "EAT-3"),
    z("Asia/Qatar", "Doha", "<+03>-3"),
    z("Europe/Istanbul", "Istanbul, Ankara", "<+03>-3"),
    z("Asia/Kuwait", "Kuwait City", "<+03>-3"),
    z("Asia/Riyadh", "Makkah, Madinah, Riyadh", "<+03>-3"),
    z("Asia/Bahrain", "Manama", "<+03>-3"),
    z("Europe/Moscow", "Moscow, Kazan", "MSK-3"),
    z("Africa/Nairobi", "Nairobi, Mogadishu, Moroni", "EAT-3"),
    z("Asia/Aden", "Sanaa, Aden", "<+03>-3"),
    // UTC+03:30
    z("Asia/Tehran", "Tehran", "<+0330>-3:30"),
    // UTC+04:00
    z("Asia/Baku", "Baku", "<+04>-4"),
    z("Asia/Dubai", "Dubai, Abu Dhabi", "<+04>-4"),
    z("Asia/Muscat", "Muscat", "<+04>-4"),
    // UTC+04:30
    z("Asia/Kabul", "Kabul", "<+0430>-4:30"),
    // UTC+05:00
    z("Asia/Almaty", "Almaty, Astana", "<+05>-5"),
    z("Asia/Ashgabat", "Ashgabat", "<+05>-5"),
    z("Asia/Dushanbe", "Dushanbe", "<+05>-5"),
    z("Asia/Karachi", "Karachi, Lahore, Islamabad", "PKT-5"),
    z("Indian/Maldives", "Male", "<+05>-5"),
    z("Asia/Tashkent", "Tashkent, Samarkand", "<+05>-5"),
    z("Asia/Yekaterinburg", "Yekaterinburg, Ufa", "<+05>-5"),
    // UTC+05:30
    z("Asia/Colombo", "Colombo", "<+0530>-5:30"),
    z("Asia/Kolkata", "Kolkata, Delhi, Mumbai", "IST-5:30"),
    // UTC+05:45
    z("Asia/Kathmandu", "Kathmandu", "<+0545>-5:45"),
    // UTC+06:00
    z("Asia/Bishkek", "Bishkek", "<+06>-6"),
    z("Asia/Dhaka", "Dhaka", "<+06>-6"),
    z("Asia/Urumqi", "Urumqi, Kashgar", "<+06>-6"),
    // UTC+06:30
    z("Asia/Yangon", "Yangon", "<+0630>-6:30"),
    // UTC+07:00
    z("Asia/Bangkok", "Bangkok, Hanoi, Phnom Penh", "<+07>-7"),
    z("Asia/Jakarta", "Jakarta, Medan, Surabaya", "WIB-7"),
    // UTC+08:00
    z("Asia/Brunei", "Bandar Seri Begawan", "<+08>-8"),
    z("Asia/Shanghai", "Beijing, Shanghai", "CST-8"),
    z("Asia/Makassar", "Makassar, Bali", "WITA-8"),
    z("Asia/Manila", "Manila", "PST-8"),
    z("Australia/Perth", "Perth", "AWST-8"),
    z("Asia/Singapore", "Singapore, Kuala Lumpur", "<+08>-8"),
    // UTC+08:45
    z("Australia/Eucla", "Eucla", "<+0845>-8:45"),
    // UTC+09:00
    z("Asia/Jayapura", "Jayapura", "WIT-9"),
    z("Asia/Seoul", "Seoul", "KST-9"),
    z("Asia/Tokyo", "Tokyo, Osaka", "JST-9"),
    // UTC+09:30
    z("Australia/Adelaide", "Adelaide", "ACST-9:30ACDT,M10.1.0,M4.1.0/3"),
    z("Australia/Darwin", "Darwin", "ACST-9:30"),
    // UTC+10:00
    z("Australia/Brisbane", "Brisbane", "AEST-10"),
    z("Australia/Sydney", "Sydney, Melbourne", "AEST-10AEDT,M10.1.0,M4.1.0/3"),
    // UTC+10:30
    z("Australia/Lord_Howe", "Lord Howe Island", "<+1030>-10:30<+11>-11,M10.1.0,M4.1.0"),
    // UTC+11:00
    z("Pacific/Guadalcanal", "Honiara, Noumea", "<+11>-11"),
    // UTC+12:00
    z("Pacific/Auckland", "Auckland, Wellington", "NZST-12NZDT,M9.5.0,M4.1.0/3"),
    z("Pacific/Fiji", "Suva", "<+12>-12"),
    // UTC+12:45
    z("Pacific/Chatham", "Chatham Islands", "<+1245>-12:45<+1345>,M9.5.0/2:45,M4.1.0/3:45"),
    // UTC+13:00
    z("Pacific/Apia", "Apia, Nuku'alofa", "<+13>-13"),
    // UTC+14:00
    z("Pacific/Kiritimati", "Kiritimati", "<+14>-14"),
];

pub fn find(id: &str) -> Option<&'static Zone> {
    ZONES.iter().find(|z| z.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Tz;
    use alloc::vec::Vec;

    fn std_offset(z: &Zone) -> i32 {
        Tz::parse(z.posix).unwrap_or_else(|| panic!("{}: {}", z.id, z.posix)).std_offset()
    }

    #[test]
    fn every_zone_parses() {
        for z in ZONES {
            assert!(Tz::parse(z.posix).is_some(), "{}: {}", z.id, z.posix);
        }
    }

    #[test]
    fn ids_are_unique_and_found() {
        for (i, z) in ZONES.iter().enumerate() {
            assert!(ZONES[..i].iter().all(|o| o.id != z.id), "{} twice", z.id);
            assert!(core::ptr::eq(find(z.id).unwrap(), z));
        }
        assert_eq!(find("Asia/Riyadh").map(|z| z.label), Some("Makkah, Madinah, Riyadh"));
        assert_eq!(find("UTC").map(|z| z.posix), Some("UTC0"));
        assert!(find("asia/riyadh").is_none() && find("").is_none());
    }

    #[test]
    fn sorted_by_standard_offset_then_label() {
        for w in ZONES.windows(2) {
            assert!((std_offset(&w[0]), w[0].label) < (std_offset(&w[1]), w[1].label), "{} before {}", w[0].id, w[1].id);
        }
    }

    #[test]
    fn labels_fit_the_ui_font() {
        for z in ZONES {
            assert!(!z.label.is_empty() && z.label.is_ascii() && z.label.len() <= 26, "{:?}", z.label);
        }
        assert!((80..=110).contains(&ZONES.len()), "{}", ZONES.len());
    }

    #[test]
    fn covers_every_standard_offset() {
        // The 37 standard offsets of the zones in tzdata 2026d's zone.tab, in minutes.
        let mut minutes: Vec<i32> = ZONES.iter().map(|z| std_offset(z) / 60).collect();
        minutes.dedup();
        #[rustfmt::skip]
        let want = [
            -660, -600, -570, -540, -480, -420, -360, -300, -240, -210, -180, -120, -60,
            0, 60, 120, 180, 210, 240, 270, 300, 330, 345, 360, 390, 420,
            480, 525, 540, 570, 600, 630, 660, 720, 765, 780, 840,
        ];
        assert_eq!(minutes, want);
    }
}
