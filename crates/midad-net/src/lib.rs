//! Networking for the Linux frontends (the Kobo kiosk and the desktop
//! simulator): what a device does in the minute or so it has Wi-Fi.
//!
//! - [`sntp`]: the time, from public NTP servers;
//! - [`http`]: a small HTTPS client on a pure-Rust TLS stack;
//! - this module: the update server's API — the time and the time zone
//!   the server guesses from the device's address, and signed release
//!   manifests and files (see `midad-ota`).
//!
//! Everything blocks with timeouts; callers show a "working" screen first.

pub mod http;
pub mod sntp;

use std::time::Duration;

use midad_ota::{Hasher, Manifest};

pub use http::Client;

/// The update server CI publishes to.
pub const DEFAULT_SERVER: &str = "https://midad-ota-production.up.railway.app";

#[derive(Debug)]
pub enum Error {
    Http(http::Error),
    Manifest(midad_ota::Error),
    /// The download's size or SHA-256 differs from the manifest's.
    Corrupt,
    /// No server or NTP answered.
    NoTime,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Http(e) => write!(f, "{e}"),
            Error::Manifest(e) => write!(f, "{e}"),
            Error::Corrupt => write!(f, "download does not match the release"),
            Error::NoTime => write!(f, "no time server answered"),
        }
    }
}

impl std::error::Error for Error {}

impl From<http::Error> for Error {
    fn from(e: http::Error) -> Self {
        Error::Http(e)
    }
}

/// What `/v1/time` says: the server's clock, and the time zone it guessed
/// from the address the request came from (when it could).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerTime {
    pub unix_ms: i64,
    pub tz: Option<String>,
    pub posix: Option<String>,
}

pub fn parse_time(body: &str) -> Option<ServerTime> {
    let mut t = ServerTime::default();
    let mut seen = false;
    for line in body.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "ms" => {
                t.unix_ms = v.parse().ok()?;
                seen = true;
            }
            "unix" if !seen => t.unix_ms = v.parse::<i64>().ok()? * 1000,
            "tz" if !v.is_empty() => t.tz = Some(v.to_string()),
            "posix" if !v.is_empty() => t.posix = Some(v.to_string()),
            _ => {}
        }
    }
    (t.unix_ms > 0).then_some(t)
}

pub fn server_time(c: &Client) -> Result<ServerTime, Error> {
    let (_, body) = c.get("/v1/time", 4096)?;
    parse_time(&String::from_utf8_lossy(&body)).ok_or(Error::Http(http::Error::Protocol("time")))
}

/// Where the time came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeSource {
    Ntp(&'static str),
    Server,
}

/// The current time: NTP first (no TLS, so it works with a clock that is
/// years off), the update server's clock when UDP is blocked. Also returns
/// the server's time-zone guess when `want_zone` (one more request).
pub fn sync_time(c: &Client, want_zone: bool) -> Result<(i64, TimeSource, Option<ServerTime>), Error> {
    let ntp = sntp::now_ms(Duration::from_secs(3));
    let zone = if want_zone || ntp.is_err() { server_time(c).ok() } else { None };
    match (ntp, &zone) {
        (Ok((t, s)), _) => Ok((t, TimeSource::Ntp(s), zone)),
        (Err(_), Some(st)) => Ok((st.unix_ms, TimeSource::Server, zone)),
        (Err(_), None) => Err(Error::NoTime),
    }
}

/// The newest release for `device` on `channel`, verified against the
/// release keys (`extra_keys` adds test keys). `current` is reported to
/// the server's check-in log.
pub fn latest(c: &Client, device: &str, channel: &str, current: u32, extra_keys: &[[u8; 32]]) -> Result<Manifest, Error> {
    let (_, body) = c.get(&format!("/v1/manifest/{device}/{channel}?build={current}"), midad_ota::MAX_LEN)?;
    let mut keys = midad_ota::keys::RELEASE.to_vec();
    keys.extend_from_slice(extra_keys);
    midad_ota::verify(&body, &keys).map_err(Error::Manifest)
}

/// Download `m`'s file into `sink`, checking its size and SHA-256 before
/// returning. `progress(done, total)` returning false cancels. The caller
/// must not use what `sink` received unless this returns `Ok`.
pub fn download(c: &Client, m: &Manifest, mut sink: impl FnMut(&[u8]) -> std::io::Result<()>, mut progress: impl FnMut(u64, u64) -> bool) -> Result<(), Error> {
    let mut hasher = Hasher::new();
    let mut done = 0u64;
    let path = format!("/v1/files/{}/{}/{}", m.device, m.build, m.file);
    c.stream(&path, 0, |chunk| {
        done += chunk.len() as u64;
        if done > m.size {
            return Err(http::Error::TooLarge);
        }
        hasher.update(chunk);
        sink(chunk).map_err(http::Error::Io)?;
        if !progress(done, m.size) {
            return Err(http::Error::Cancelled);
        }
        Ok(())
    })?;
    if done != m.size || hasher.finish() != m.sha256 {
        return Err(Error::Corrupt);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_bodies() {
        let t = parse_time("unix=1793318400\nms=1793318400123\ntz=America/Edmonton\nposix=MST7MDT,M3.2.0,M11.1.0\n").unwrap();
        assert_eq!(t.unix_ms, 1_793_318_400_123);
        assert_eq!(t.tz.as_deref(), Some("America/Edmonton"));
        assert_eq!(t.posix.as_deref(), Some("MST7MDT,M3.2.0,M11.1.0"));
        let t = parse_time("unix=1793318400\n").unwrap();
        assert_eq!((t.unix_ms, t.tz), (1_793_318_400_000, None));
        assert!(parse_time("<html>").is_none());
    }
}
