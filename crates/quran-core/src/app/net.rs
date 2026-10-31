//! Wi-Fi, time and update work the app asks the platform to do.
//!
//! The app never touches a radio: a screen that needs the network sets a
//! [`Request`] and shows a "working" screen; the platform takes the request
//! ([`App::take_request`]), does it (joining the saved network first, and
//! dropping Wi-Fi again when done), and hands back a [`Reply`]
//! ([`App::reply`]). Wi-Fi stays off the rest of the time.
//!
//! The network credentials live in their own file (`wifi.txt` next to
//! `state.txt`), written only when they change and editable on a computer.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

/// Work for the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// List the networks in range → [`Reply::Networks`].
    Scan,
    /// Join the network in `App::wifi` (credentials just entered) and set
    /// the clock → [`Reply::Joined`], then [`Reply::Time`].
    Join,
    /// Join the saved network and set the clock → [`Reply::Time`].
    SyncTime,
    /// Fetch and verify the newest release → [`Reply::Update`].
    CheckUpdate,
    /// Download, verify and install the release the last check found →
    /// [`Reply::Progress`] while downloading; on success the platform
    /// restarts into it, so the only other answer is [`Reply::Failed`].
    Install,
}

/// A network in range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub ssid: String,
    /// Signal in dBm (−30 strong … −90 weak).
    pub rssi: i8,
    pub secure: bool,
}

impl Network {
    /// Signal bars, 1–4.
    pub fn bars(&self) -> u8 {
        match self.rssi {
            r if r >= -55 => 4,
            r if r >= -67 => 3,
            r if r >= -78 => 2,
            _ => 1,
        }
    }
}

/// Parse the platform's scan list: one network per line,
/// `rssi<TAB>secure(0/1)<TAB>ssid`. Hidden (empty) names and duplicates are
/// dropped (the strongest of a name stays), strongest first.
pub fn parse_networks(text: &str) -> Vec<Network> {
    let mut out: Vec<Network> = Vec::new();
    for line in text.split('\n') {
        let mut parts = line.splitn(3, '\t');
        let (Some(rssi), Some(secure), Some(ssid)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let ssid = ssid.trim_end_matches('\r');
        let Ok(rssi) = rssi.trim().parse::<i32>() else { continue };
        if ssid.is_empty() || ssid.len() > 32 {
            continue;
        }
        let n = Network { ssid: String::from(ssid), rssi: rssi.clamp(-127, 0) as i8, secure: secure.trim() != "0" };
        match out.iter_mut().find(|o| o.ssid == n.ssid) {
            Some(o) if o.rssi < n.rssi => *o = n,
            Some(_) => {}
            None => out.push(n),
        }
    }
    out.sort_by(|a, b| b.rssi.cmp(&a.rssi).then_with(|| a.ssid.cmp(&b.ssid)));
    out
}

/// What the newest release means for this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateInfo {
    UpToDate,
    Available { build: u32, version: String, size: u64, notes: String },
    /// Newer, but it needs a Quran pack this card does not have.
    NeedsPack { version: String, min: u16, max: u16 },
}

/// The platform's answer to a [`Request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Networks(Vec<Network>),
    /// The network accepted the credentials.
    Joined,
    /// The clock is set to `utc` (Unix seconds). `zone` is the time zone the
    /// update server guessed from the device's address: (IANA id, POSIX rule).
    Time { utc: i64, zone: Option<(String, String)> },
    Update(UpdateInfo),
    Progress { done: u64, total: u64 },
    /// Shown to the user as the reason.
    Failed(String),
}

/// The saved Wi-Fi network.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiConfig {
    pub ssid: String,
    pub password: String,
}

/// Can `v` be written as a plain `key=value` line and read back the same?
fn plain(v: &str) -> bool {
    !v.starts_with([' ', '\t']) && !v.ends_with([' ', '\t']) && v.chars().all(|c| !c.is_control())
}

fn hex(v: &str) -> String {
    let mut s = String::new();
    for b in v.bytes() {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn unhex(v: &str) -> Option<String> {
    let b = v.trim().as_bytes();
    if !b.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.chunks(2) {
        let s = core::str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(s, 16).ok()?);
    }
    String::from_utf8(out).ok()
}

impl WifiConfig {
    pub fn is_set(&self) -> bool {
        !self.ssid.is_empty()
    }

    /// `wifi.txt`: `ssid=` / `password=` lines, or `ssid_hex=` /
    /// `password_hex=` for values a plain line cannot carry (leading or
    /// trailing spaces, control characters).
    pub fn to_text(&self) -> String {
        let mut out = String::from("# Wi-Fi network for time sync and updates (Midad).\n");
        for (key, v) in [("ssid", &self.ssid), ("password", &self.password)] {
            if plain(v) {
                let _ = writeln!(out, "{key}={v}");
            } else {
                let _ = writeln!(out, "{key}_hex={}", hex(v));
            }
        }
        out
    }

    /// Values are taken as they stand after the `=` (a password may end in
    /// a space only through the `_hex` form); `#` starts a comment line.
    pub fn from_text(text: &str) -> Self {
        let mut w = WifiConfig::default();
        for line in text.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.trim_start().starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "ssid" => w.ssid = String::from(v),
                "password" => w.password = String::from(v),
                "ssid_hex" => w.ssid = unhex(v).unwrap_or_default(),
                "password_hex" => w.password = unhex(v).unwrap_or_default(),
                _ => {}
            }
        }
        truncate_at_char(&mut w.ssid, 32);
        truncate_at_char(&mut w.password, 64);
        w
    }
}

/// At most `max` bytes, cut at a character boundary (a hand-edited file
/// may hold any text).
fn truncate_at_char(s: &mut String, max: usize) {
    if s.len() > max {
        let mut n = max;
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        s.truncate(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_round_trip() {
        for (ssid, password) in [("Home", "correct horse"), ("café = wifi", " leading and trailing "), ("tab\there", ""), ("", "")] {
            let w = WifiConfig { ssid: ssid.into(), password: password.into() };
            assert_eq!(WifiConfig::from_text(&w.to_text()), w, "{ssid:?}");
        }
        let hand = "# my network\r\nssid=My Net\r\npassword=p=ss#1\r\n";
        let w = WifiConfig::from_text(hand);
        assert_eq!((w.ssid.as_str(), w.password.as_str()), ("My Net", "p=ss#1"));
    }

    #[test]
    fn long_values_cut_at_a_character() {
        // 11 three-byte characters (33 bytes), and 65 bytes of two-byte ones.
        let text = alloc::format!("ssid={}\npassword={}x\n", "网".repeat(11), "é".repeat(32));
        let w = WifiConfig::from_text(&text);
        assert_eq!(w.ssid, "网".repeat(10));
        assert_eq!(w.password, "é".repeat(32));
        let hex = alloc::format!("ssid_hex={}\n", hex(&"网".repeat(11)));
        assert_eq!(WifiConfig::from_text(&hex).ssid, "网".repeat(10));
    }

    #[test]
    fn scan_lists() {
        let n = parse_networks("-70\t1\tHome\n-40\t1\tHome\n-80\t0\tCafe\n-50\t1\t\nbad line\n-60\t1\tOffice\r\n");
        let names: Vec<&str> = n.iter().map(|x| x.ssid.as_str()).collect();
        assert_eq!(names, ["Home", "Office", "Cafe"]);
        assert_eq!(n[0].rssi, -40, "the strongest of a name stays");
        assert!(!n[2].secure);
        assert_eq!((n[0].bars(), n[1].bars(), n[2].bars()), (4, 3, 1));
    }
}
