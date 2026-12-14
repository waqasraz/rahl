//! Who uses Raḥl, as far as the server can tell: devices running it (their
//! update check-ins) and the web installer's reports of each step. Devices
//! send no id, so a device is counted by its address; two X4s behind one
//! router count once, and one X4 on two networks counts twice.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::checkins::Checkin;

/// Steps the web installer reports, in the page's order.
pub const STEPS: &[&str] = &["connect", "backup", "install", "card", "restore"];

/// One step of the web installer finishing or failing, as logged in
/// `installer.jsonl`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// When, as RFC 3339 UTC.
    pub t: String,
    pub step: String,
    pub ok: bool,
    /// The model installed (`x4pro`, `x4c`) or the pack (`pack-x4`).
    pub device: Option<String>,
    /// The build installed or copied.
    pub build: Option<u32>,
    /// Why it failed, as the page showed it.
    pub error: Option<String>,
    pub ip: Option<String>,
    pub ua: Option<String>,
}

/// `text` with every MAC address replaced by `<mac>`: six hex pairs joined
/// by `:` or `-`, or twelve hex digits in a row, not inside a longer run of
/// hex digits (such as a SHA-256). Whatever comes before or after, even a
/// separator, as in `MAC:aa:bb:…` or `-aa-bb-…`, is kept.
pub fn redact_macs(text: &str) -> String {
    let b = text.as_bytes();
    let hex = |i: usize| b.get(i).is_some_and(u8::is_ascii_hexdigit);
    // The length of a MAC starting at `i`, if one does.
    let mac_at = |i: usize| -> Option<usize> {
        if i > 0 && hex(i - 1) {
            return None;
        }
        let sep = b.get(i + 2).copied().filter(|&c| c == b':' || c == b'-');
        let len = match sep {
            Some(sep) => {
                let ok = (0..6).all(|k| hex(i + k * 3) && hex(i + k * 3 + 1))
                    && (1..6).all(|k| b.get(i + k * 3 - 1) == Some(&sep));
                // Not when the pattern goes on (`AC:aa:…:ee` in
                // `MAC:aa:…:ff`); the MAC starts further on.
                // Only a whole extra pair counts: in `…:ff:error` the MAC
                // ends at `ff`.
                let goes_on =
                    b.get(i + 17) == Some(&sep) && hex(i + 18) && hex(i + 19) && !hex(i + 20);
                (ok && !goes_on).then_some(17)?
            }
            None => (0..12).all(|k| hex(i + k)).then_some(12)?,
        };
        (!hex(i + len)).then_some(len)
    };
    let mut out = String::with_capacity(text.len());
    let (mut i, mut copied) = (0, 0);
    while i < b.len() {
        // MACs are ASCII, so `i` is a char boundary whenever one matches.
        match mac_at(i) {
            Some(len) => {
                out.push_str(&text[copied..i]);
                out.push_str("<mac>");
                i += len;
                copied = i;
            }
            None => i += 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Devices of one kind seen running Raḥl.
#[derive(Debug, PartialEq, Eq)]
pub struct DeviceRow {
    pub device: String,
    /// Distinct addresses.
    pub addresses: usize,
    /// Distinct addresses running a release build (not 0, a dev build).
    pub release: usize,
    pub newest_build: Option<u32>,
    pub last_seen: String,
}

/// User-Agent prefixes of Raḥl on a device; the dev tools (`rahl-sim`,
/// `rahl-fetch-release`, `rahl-probe`) send others.
const DEVICE_AGENTS: &[&str] = &["rahl-x4/", "rahl-kobo/"];

/// Check-ins from Raḥl on a device (not browsers, CI or dev tools) since
/// `since`, by device kind.
pub fn devices(checkins: &[Checkin], since: &str) -> Vec<DeviceRow> {
    #[derive(Default)]
    struct Acc {
        ips: BTreeSet<String>,
        release: BTreeSet<String>,
        newest: Option<u32>,
        last: String,
    }
    let mut by_device: BTreeMap<&str, Acc> = BTreeMap::new();
    for c in checkins {
        let from_rahl =
            c.ua.as_deref()
                .is_some_and(|ua| DEVICE_AGENTS.iter().any(|p| ua.starts_with(p)));
        if !from_rahl || c.t.as_str() < since {
            continue;
        }
        let acc = by_device.entry(&c.device).or_default();
        // A check-in without an address still updates the build and the
        // time, but is not counted as an address.
        if let Some(ip) = &c.ip {
            if c.build.is_some_and(|b| b > 0) {
                acc.release.insert(ip.clone());
            }
            acc.ips.insert(ip.clone());
        }
        acc.newest = acc.newest.max(c.build);
        if c.t > acc.last {
            acc.last = c.t.clone();
        }
    }
    by_device
        .into_iter()
        .map(|(device, acc)| DeviceRow {
            device: device.to_owned(),
            addresses: acc.ips.len(),
            release: acc.release.len(),
            newest_build: acc.newest,
            last_seen: acc.last,
        })
        .collect()
}

/// One installer step's results.
#[derive(Debug, PartialEq, Eq)]
pub struct StepRow {
    pub step: String,
    pub ok: usize,
    pub failed: usize,
    /// Distinct addresses where the step succeeded at least once.
    pub ok_addresses: usize,
}

/// The installer's reports since `since`, one row per step in page order.
///
/// Unlike [`devices`], nothing is filtered by User-Agent: the reports come
/// from browsers, and the endpoint takes posts from anyone. So `ok` and
/// `failed` can be inflated by hand; `ok_addresses` is the sturdier figure.
/// The page is for a rough sense of use, nothing depends on it.
pub fn installer(reports: &[Report], since: &str) -> Vec<StepRow> {
    STEPS
        .iter()
        .map(|&step| {
            let mut row = StepRow {
                step: step.to_owned(),
                ok: 0,
                failed: 0,
                ok_addresses: 0,
            };
            let mut ips = BTreeSet::new();
            for r in reports
                .iter()
                .filter(|r| r.step == step && r.t.as_str() >= since)
            {
                if r.ok {
                    row.ok += 1;
                    if let Some(ip) = r.ip.as_deref() {
                        ips.insert(ip);
                    }
                } else {
                    row.failed += 1;
                }
            }
            row.ok_addresses = ips.len();
            row
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkin(t: &str, device: &str, build: Option<u32>, ip: &str, ua: &str) -> Checkin {
        Checkin {
            t: t.to_owned(),
            device: device.to_owned(),
            channel: "stable".to_owned(),
            build,
            ip: Some(ip.to_owned()),
            ua: Some(ua.to_owned()),
        }
    }

    fn report(t: &str, step: &str, ok: bool, ip: &str) -> Report {
        Report {
            t: t.to_owned(),
            step: step.to_owned(),
            ok,
            device: None,
            build: None,
            error: None,
            ip: Some(ip.to_owned()),
            ua: None,
        }
    }

    #[test]
    fn redacts_macs() {
        assert_eq!(
            redact_macs(
                "The backup is from another X4 (AA:bb:cc:dd:ee:0f); back this one up first."
            ),
            "The backup is from another X4 (<mac>); back this one up first."
        );
        assert_eq!(redact_macs("x4 aa-bb-cc-dd-ee-ff."), "x4 <mac>.");
        assert_eq!(redact_macs("mac aabbccddeeff here"), "mac <mac> here");
        assert_eq!(redact_macs("aa:bb:cc:dd:ee:ff-"), "<mac>-");
        assert_eq!(redact_macs("-aa:bb:cc:dd:ee:ff"), "-<mac>");
        assert_eq!(redact_macs("MAC:aa:bb:cc:dd:ee:ff"), "MAC:<mac>");
        assert_eq!(redact_macs(":aabbccddeeff:"), ":<mac>:");
        assert_eq!(redact_macs("aa:bb:cc:dd:ee:ff:error"), "<mac>:error");
        assert_eq!(redact_macs("aa-bb-cc-dd-ee-ff-error"), "<mac>-error");
        assert_eq!(redact_macs("aa:bb:cc:dd:ee:ff:abcdef"), "<mac>:abcdef");
        assert_eq!(
            redact_macs("مِداد aa-bb-cc-dd-ee-ff مِداد"),
            "مِداد <mac> مِداد"
        );
        // Not MACs: mixed separators, longer hex runs, short ones.
        for keep in [
            "aa:bb-cc:dd:ee:ff",
            "sha 0123456789abcdef0123456789abcdef",
            "aabbccddeeff00",
            "at 0x10000 - 0x20000",
            "Timeout: failed to connect",
            "مِداد",
        ] {
            assert_eq!(redact_macs(keep), keep);
        }
    }

    #[test]
    fn counts_devices_running_rahl() {
        let since = "2026-12-01T00:00:00Z";
        let log = [
            // Too old.
            checkin(
                "2026-11-30T23:59:59Z",
                "x4pro",
                Some(190),
                "198.51.100.1",
                "rahl-x4/0.2.190",
            ),
            // A browser and CI, not devices.
            checkin(
                "2026-12-02T00:00:00Z",
                "x4pro",
                None,
                "198.51.100.2",
                "Mozilla/5.0",
            ),
            checkin(
                "2026-12-02T00:00:00Z",
                "pack-x4",
                None,
                "198.51.100.3",
                "curl/8.18.0",
            ),
            checkin(
                "2026-12-02T00:00:00Z",
                "kobo",
                Some(64),
                "198.51.100.3",
                "rahl-fetch-release",
            ),
            checkin(
                "2026-12-03T00:00:00Z",
                "x4pro",
                Some(0),
                "198.51.100.4",
                "rahl-x4/0.1.0-dev",
            ),
            checkin(
                "2026-12-04T00:00:00Z",
                "x4pro",
                Some(199),
                "198.51.100.5",
                "rahl-x4/0.2.199",
            ),
            checkin(
                "2026-12-05T00:00:00Z",
                "x4pro",
                Some(201),
                "198.51.100.5",
                "rahl-x4/0.2.201",
            ),
            checkin(
                "2026-12-06T00:00:00Z",
                "kobo",
                Some(201),
                "198.51.100.6",
                "rahl-kobo/0.2.201",
            ),
            // No address: counts toward the time and build, not the addresses.
            Checkin {
                ip: None,
                ..checkin(
                    "2026-12-07T00:00:00Z",
                    "kobo",
                    Some(202),
                    "",
                    "rahl-kobo/0.2.202",
                )
            },
        ];
        assert_eq!(
            devices(&log, since),
            [
                DeviceRow {
                    device: "kobo".to_owned(),
                    addresses: 1,
                    release: 1,
                    newest_build: Some(202),
                    last_seen: "2026-12-07T00:00:00Z".to_owned(),
                },
                DeviceRow {
                    device: "x4pro".to_owned(),
                    addresses: 2,
                    release: 1,
                    newest_build: Some(201),
                    last_seen: "2026-12-05T00:00:00Z".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn counts_installer_steps() {
        let since = "2026-12-01T00:00:00Z";
        let log = [
            report("2026-11-01T00:00:00Z", "install", true, "198.51.100.9"),
            report("2026-12-02T00:00:00Z", "connect", true, "198.51.100.1"),
            report("2026-12-02T00:01:00Z", "install", false, "198.51.100.1"),
            report("2026-12-02T00:02:00Z", "install", true, "198.51.100.1"),
            report("2026-12-03T00:00:00Z", "install", true, "198.51.100.1"),
            report("2026-12-03T00:00:00Z", "install", true, "198.51.100.2"),
            Report {
                ip: None,
                ..report("2026-12-04T00:00:00Z", "card", true, "")
            },
        ];
        let rows = installer(&log, since);
        assert_eq!(rows.len(), STEPS.len());
        let install = rows.iter().find(|r| r.step == "install").unwrap();
        assert_eq!(
            (install.ok, install.failed, install.ok_addresses),
            (3, 1, 2)
        );
        let card = rows.iter().find(|r| r.step == "card").unwrap();
        assert_eq!((card.ok, card.failed, card.ok_addresses), (1, 0, 0));
    }
}
