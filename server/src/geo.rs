//! The time zone for `/v1/time`: client IP → IANA zone (from an IP
//! geolocation service) → POSIX TZ string (from the system's tzdata), so a
//! device without a zone database can still show local time.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use reqwest::header::HeaderMap;
use reqwest::StatusCode;
use tracing::{debug, warn};

const TIMEOUT: Duration = Duration::from_secs(2);
/// How long an answer is remembered; time zones rarely change.
const CACHE_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// After a failed lookup (timeout, server error), how soon to try again.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
const CACHE_SIZE: usize = 1000;
/// The answer is a few dozen bytes; anything much bigger is not one.
const MAX_RESPONSE: usize = 16 * 1024;

/// A device's time zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    /// IANA name, e.g. `America/Edmonton`.
    pub tz: String,
    /// POSIX TZ rule, e.g. `MST7MDT,M3.2.0,M11.1.0`, when tzdata has one.
    pub posix: Option<String>,
}

pub struct Geo {
    url: Option<String>,
    zoneinfo: PathBuf,
    http: reqwest::Client,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    cache: HashMap<IpAddr, Cached>,
    /// The service asked us to wait until then. ip-api.com's free tier
    /// allows 45 requests a minute and bans addresses that keep going over.
    paused_until: Option<Instant>,
}

struct Cached {
    at: Instant,
    ttl: Duration,
    zone: Option<Zone>,
}

impl Geo {
    /// `url` contains `{ip}`; `None` disables lookups.
    pub fn new(url: Option<String>, zoneinfo: PathBuf) -> Geo {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .user_agent(concat!("midad-ota-server/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("the HTTP client configuration is valid");
        Geo {
            url,
            zoneinfo,
            http,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The time zone of `ip`, if lookups are on, the address is public and
    /// the service knows it. Any failure is just `None`.
    pub async fn zone_for(&self, ip: IpAddr) -> Option<Zone> {
        let url = self.url.as_deref()?;
        let ip = ip.to_canonical();
        if !is_public(ip) {
            return None;
        }
        if let Some(cached) = self.cached(ip) {
            return cached;
        }
        if self.paused() {
            debug!(%ip, "time-zone lookups paused by the service's rate limit");
            return None;
        }
        let (zone, ttl) = match self.fetch(url, ip).await {
            Ok(Some(tz)) => {
                let posix = posix_tz(&self.zoneinfo, &tz).await;
                (Some(Zone { tz, posix }), CACHE_TTL)
            }
            Ok(None) => (None, CACHE_TTL),
            Err(e) => {
                warn!(%ip, error = %e, "time-zone lookup failed");
                (None, RETRY_AFTER)
            }
        };
        self.remember(ip, zone.clone(), ttl);
        zone
    }

    /// Asks the service about `ip`. `Ok(None)` means it answered but knows
    /// no zone for the address.
    async fn fetch(&self, url: &str, ip: IpAddr) -> Result<Option<String>, String> {
        let url = url.replace("{ip}", &ip.to_string());
        let mut response = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        self.follow_rate_limit(response.status(), response.headers());
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_RESPONSE {
                return Err("response too large".to_owned());
            }
        }
        parse_zone_response(&body)
    }

    /// ip-api.com reports `X-Rl` (requests left in the current minute) and
    /// `X-Ttl` (seconds until it resets); clients must stop at zero.
    fn follow_rate_limit(&self, status: StatusCode, headers: &HeaderMap) {
        let number = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        if status == StatusCode::TOO_MANY_REQUESTS || number("x-rl") == Some(0) {
            let wait = Duration::from_secs(number("x-ttl").unwrap_or(60).clamp(1, 3600));
            warn!(
                seconds = wait.as_secs(),
                "time-zone service rate limit reached; pausing lookups"
            );
            self.state().paused_until = Some(Instant::now() + wait);
        }
    }

    fn paused(&self) -> bool {
        let mut state = self.state();
        match state.paused_until {
            Some(until) if Instant::now() < until => true,
            Some(_) => {
                state.paused_until = None;
                false
            }
            None => false,
        }
    }

    /// `None` when nothing (current) is cached; `Some(None)` when the answer
    /// was that the address has no known zone.
    fn cached(&self, ip: IpAddr) -> Option<Option<Zone>> {
        let state = self.state();
        let entry = state.cache.get(&ip)?;
        (entry.at.elapsed() < entry.ttl).then(|| entry.zone.clone())
    }

    fn remember(&self, ip: IpAddr, zone: Option<Zone>, ttl: Duration) {
        let mut state = self.state();
        if state.cache.len() >= CACHE_SIZE && !state.cache.contains_key(&ip) {
            state
                .cache
                .retain(|_, entry| entry.at.elapsed() < entry.ttl);
            if state.cache.len() >= CACHE_SIZE {
                // Still full of live entries: forget the oldest.
                let oldest = state
                    .cache
                    .iter()
                    .min_by_key(|(_, entry)| entry.at)
                    .map(|(ip, _)| *ip);
                if let Some(oldest) = oldest {
                    state.cache.remove(&oldest);
                }
            }
        }
        let at = Instant::now();
        state.cache.insert(ip, Cached { at, ttl, zone });
    }
}

/// Reads the zone from a lookup response. Works with ip-api.com
/// (`{"status":"success","timezone":"…"}`) and with services that return
/// just `{"timezone":"…"}`.
fn parse_zone_response(body: &[u8]) -> Result<Option<String>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid JSON: {e}"))?;
    if let Some(status) = value.get("status") {
        if status.as_str() != Some("success") {
            return Ok(None);
        }
    }
    Ok(value
        .get("timezone")
        .and_then(|tz| tz.as_str())
        .filter(|tz| is_valid_tz_name(tz))
        .map(str::to_owned))
}

/// Addresses worth looking up: not private, loopback, link-local or
/// otherwise reserved.
pub fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && (b & 0xc0) == 64)) // 100.64.0.0/10, carrier-grade NAT
        }
        IpAddr::V6(ip) => {
            let first = ip.segments()[0];
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (first & 0xfe00) == 0xfc00 // fc00::/7, unique local
                || (first & 0xffc0) == 0xfe80) // fe80::/10, link-local
        }
    }
}

/// IANA zone names such as `America/Argentina/Buenos_Aires` or `Etc/GMT+5`.
/// Checked before a name from the network is used as a file path.
pub fn is_valid_tz_name(tz: &str) -> bool {
    (1..=64).contains(&tz.len())
        && !tz.starts_with('/')
        && !tz.contains("..")
        && tz
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-' | b'/'))
}

/// The POSIX TZ string for `tz`, read from its TZif file under `zoneinfo`.
pub async fn posix_tz(zoneinfo: &Path, tz: &str) -> Option<String> {
    if !is_valid_tz_name(tz) {
        return None;
    }
    let data = tokio::fs::read(zoneinfo.join(tz)).await.ok()?;
    tzif_footer(&data)
}

/// TZif files of version 2 and later end with `\n<POSIX TZ string>\n`.
pub fn tzif_footer(data: &[u8]) -> Option<String> {
    if data.len() < 5 || !data.starts_with(b"TZif") || data[4] < b'2' {
        return None;
    }
    let body = data.strip_suffix(b"\n")?;
    let start = body.iter().rposition(|&b| b == b'\n')? + 1;
    let footer = std::str::from_utf8(&body[start..]).ok()?;
    let plausible =
        (1..=100).contains(&footer.len()) && footer.bytes().all(|b| b.is_ascii_graphic());
    plausible.then(|| footer.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_addresses() {
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "127.0.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "192.0.2.1",
            "203.0.113.9",
            "224.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00::1",
            "ff02::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn zone_names() {
        for tz in [
            "America/Edmonton",
            "Etc/GMT+5",
            "America/Port-au-Prince",
            "America/Argentina/Buenos_Aires",
            "UTC",
        ] {
            assert!(is_valid_tz_name(tz), "{tz}");
        }
        for tz in [
            "",
            "/etc/passwd",
            "../etc/passwd",
            "America/../../etc",
            "Europe/Lon don",
            "a\\b",
            "Ame.rica",
        ] {
            assert!(!is_valid_tz_name(tz), "{tz}");
        }
    }

    #[test]
    fn tzif_footers() {
        let tzif = |version: u8, footer: &str| {
            let mut data = b"TZif".to_vec();
            data.push(version);
            data.extend_from_slice(&[0, 1, 2, b'\n', 3, 4]); // binary data may contain newlines
            data.extend_from_slice(format!("\n{footer}\n").as_bytes());
            data
        };
        assert_eq!(
            tzif_footer(&tzif(b'2', "MST7MDT,M3.2.0,M11.1.0")),
            Some("MST7MDT,M3.2.0,M11.1.0".to_owned())
        );
        assert_eq!(
            tzif_footer(&tzif(b'3', "<+0545>-5:45")),
            Some("<+0545>-5:45".to_owned())
        );
        assert_eq!(
            tzif_footer(&tzif(0, "EST5")),
            None,
            "version 1 has no footer"
        );
        assert_eq!(tzif_footer(&tzif(b'2', "")), None);
        assert_eq!(tzif_footer(b"not a zone file\nEST5\n"), None);
        assert_eq!(tzif_footer(b"TZif2 no trailing newline"), None);
    }

    #[test]
    fn zone_responses() {
        let parse = |s: &str| parse_zone_response(s.as_bytes());
        assert_eq!(
            parse(r#"{"status":"success","timezone":"America/Edmonton"}"#),
            Ok(Some("America/Edmonton".to_owned()))
        );
        assert_eq!(
            parse(r#"{"status":"fail","message":"private range"}"#),
            Ok(None)
        );
        assert_eq!(
            parse(r#"{"timezone":"Asia/Karachi"}"#),
            Ok(Some("Asia/Karachi".to_owned()))
        );
        assert_eq!(
            parse(r#"{"status":"success","timezone":"../../etc/passwd"}"#),
            Ok(None)
        );
        assert_eq!(parse(r#"{"status":"success"}"#), Ok(None));
        assert!(parse("<html>").is_err());
    }
}
