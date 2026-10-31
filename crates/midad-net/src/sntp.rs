//! Simple Network Time Protocol (RFC 4330) client: one request, one reply,
//! the clock offset from the four timestamps. Accurate to a few tens of
//! milliseconds on a home network, far better than a minute clock needs.

use std::io;
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Seconds from 1900-01-01 (NTP's epoch) to 1970-01-01.
const NTP_TO_UNIX: i64 = 2_208_988_800;

/// Public servers tried in order.
pub const SERVERS: [&str; 3] = ["pool.ntp.org", "time.google.com", "time.cloudflare.com"];

fn unix_ms_now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// NTP 64-bit timestamp → Unix milliseconds. The 32-bit seconds field wraps
/// in 2036; values that would fall before 2026 are taken from the next era.
fn ntp_to_unix_ms(b: &[u8]) -> i64 {
    let secs = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as i64;
    let frac = u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as i64;
    let mut unix = secs - NTP_TO_UNIX;
    if unix < 1_767_225_600 {
        unix += 1 << 32;
    }
    unix * 1000 + ((frac * 1000) >> 32)
}

fn unix_ms_to_ntp(ms: i64) -> [u8; 8] {
    let secs = (ms.div_euclid(1000) + NTP_TO_UNIX) as u32;
    // Rounded up, so that the floor in ntp_to_unix_ms gives `ms` back.
    let frac = (((ms.rem_euclid(1000) << 32) + 999) / 1000) as u32;
    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&secs.to_be_bytes());
    out[4..].copy_from_slice(&frac.to_be_bytes());
    out
}

/// Ask one server; returns the current Unix time in milliseconds.
pub fn query(server: &str, timeout: Duration) -> io::Result<i64> {
    let addr = (server, 123).to_socket_addrs()?.find(|a| a.is_ipv4()).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no IPv4 address"))?;
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.set_read_timeout(Some(timeout))?;
    sock.connect(addr)?;
    let mut req = [0u8; 48];
    req[0] = 0x23; // LI 0, version 4, mode 3 (client)
    let t0 = unix_ms_now();
    let stamp = unix_ms_to_ntp(t0);
    req[40..48].copy_from_slice(&stamp);
    sock.send(&req)?;
    let mut resp = [0u8; 128];
    let n = sock.recv(&mut resp)?;
    let t3 = unix_ms_now();
    parse_reply(&resp[..n], &stamp, t0, t3)
}

/// Check a reply and turn it into the current time at `t3`.
fn parse_reply(resp: &[u8], sent: &[u8; 8], t0: i64, t3: i64) -> io::Result<i64> {
    let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, format!("bad NTP reply: {why}"));
    if resp.len() < 48 {
        return Err(bad("short"));
    }
    let (li, mode, stratum) = (resp[0] >> 6, resp[0] & 7, resp[1]);
    if mode != 4 && mode != 5 {
        return Err(bad("not a server reply"));
    }
    if li == 3 || stratum == 0 || stratum > 15 {
        // Unsynchronised server or a kiss-o'-death.
        return Err(bad("server not synchronised"));
    }
    if &resp[24..32] != sent {
        return Err(bad("reply to another request"));
    }
    let t1 = ntp_to_unix_ms(&resp[32..40]);
    let t2 = ntp_to_unix_ms(&resp[40..48]);
    let offset = ((t1 - t0) + (t2 - t3)) / 2;
    Ok(t3 + offset)
}

/// Try each of [`SERVERS`] until one answers.
pub fn now_ms(timeout: Duration) -> io::Result<(i64, &'static str)> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no server");
    for s in SERVERS {
        match query(s, timeout) {
            Ok(t) => return Ok((t, s)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_round_trip() {
        for ms in [1_793_318_400_123i64, 2_085_978_496_000, 4_294_967_296_000] {
            assert_eq!(ntp_to_unix_ms(&unix_ms_to_ntp(ms)), ms, "{ms}");
        }
    }

    #[test]
    fn offset_from_a_reply() {
        // The client clock is 2011; the server says 2026-10-30 00:00:01.
        let t0 = 1_312_362_900_000i64;
        let sent = unix_ms_to_ntp(t0);
        let mut r = [0u8; 48];
        r[0] = 0x24; // version 4, server
        r[1] = 2;
        r[24..32].copy_from_slice(&sent);
        let server = 1_793_318_401_000i64;
        r[32..40].copy_from_slice(&unix_ms_to_ntp(server));
        r[40..48].copy_from_slice(&unix_ms_to_ntp(server + 2));
        let got = parse_reply(&r, &sent, t0, t0 + 40).unwrap();
        // Half the 40 ms round trip, minus the 2 ms the server held it.
        assert_eq!(got, server + 21);
        let mut stale = r;
        stale[24] ^= 1;
        assert!(parse_reply(&stale, &sent, t0, t0 + 40).is_err());
        let mut kod = r;
        kod[1] = 0;
        assert!(parse_reply(&kod, &sent, t0, t0 + 40).is_err());
    }
}
