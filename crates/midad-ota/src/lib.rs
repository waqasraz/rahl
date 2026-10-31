//! Signed update manifests for Midād firmware.
//!
//! A device asks the update server for `/v1/manifest/{device}/{channel}` and
//! gets a short text file naming the newest build, its size and SHA-256 and
//! the Quran pack versions it reads. CI signs the file with the release key
//! (Ed25519), which only CI holds; the matching public key is compiled into
//! every firmware ([`keys::RELEASE`]). A device installs nothing whose
//! manifest does not verify, whose download does not hash to the manifest's
//! digest, or whose build is not newer than its own. The transport (TLS or
//! not) therefore only has to deliver the bytes.
//!
//! ```text
//! midad-ota 1
//! device=x4pro
//! channel=stable
//! build=123
//! version=0.2.123
//! commit=2bab77c
//! date=2026-10-31T12:00:00Z
//! file=firmware.bin
//! size=734512
//! sha256=<64 hex>
//! pack_min=2
//! pack_max=3
//! notes=one line of text
//! sig=<128 hex>
//! ```
//!
//! The signature covers every byte before the `sig=` line. Unknown keys are
//! ignored, so a later format can add fields that older firmware skips.
//!
//! `no_std` + `alloc`; the `cli` feature adds the `midad-release` tool that
//! CI uses to sign manifests.

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod keys;

use alloc::string::String;
use core::fmt::Write as _;

use sha2::Digest as _;

/// First line of every manifest.
pub const HEADER: &str = "midad-ota 1";
/// Largest manifest a device accepts (a real one is ~400 bytes).
pub const MAX_LEN: usize = 4096;

/// Device ids, as used in manifests and server paths.
pub const DEVICE_X4PRO: &str = "x4pro";
pub const DEVICE_X4C: &str = "x4c";
pub const DEVICE_KOBO: &str = "kobo";
/// The channel CI publishes main to.
pub const CHANNEL_STABLE: &str = "stable";

// ------------------------------------------------------------ build identity

const fn parse_u64(s: Option<&str>) -> u64 {
    let Some(s) = s else { return 0 };
    let b = s.as_bytes();
    let mut i = 0;
    let mut v: u64 = 0;
    while i < b.len() {
        let c = b[i];
        if c < b'0' || c > b'9' {
            return 0;
        }
        v = v * 10 + (c - b'0') as u64;
        i += 1;
    }
    v
}

/// This build's number. CI sets `MIDAD_BUILD` (the commit count of main)
/// when it compiles a release; a local build is 0, older than any release.
pub const BUILD: u32 = parse_u64(option_env!("MIDAD_BUILD")) as u32;
/// Human-readable version (`MIDAD_VERSION`, e.g. "0.2.123").
pub const VERSION: &str = match option_env!("MIDAD_VERSION") {
    Some(v) => v,
    None => concat!(env!("CARGO_PKG_VERSION"), "-dev"),
};
/// Short commit hash of the build (`MIDAD_COMMIT`).
pub const COMMIT: &str = match option_env!("MIDAD_COMMIT") {
    Some(c) => c,
    None => "local",
};
/// No real clock can read earlier than this: the release's build time
/// (`MIDAD_BUILD_TIME`, Unix seconds), or 2026-10-30 for a local build. A
/// device whose clock is behind it knows the clock was never set, and a
/// TLS check of a certificate's validity dates uses this floor instead.
pub const TIME_FLOOR: i64 = {
    let t = parse_u64(option_env!("MIDAD_BUILD_TIME"));
    if t == 0 {
        1_793_318_400
    } else {
        t as i64
    }
};

// ------------------------------------------------------------------ manifest

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The first line is not [`HEADER`] (an HTML error page, a truncated
    /// download…).
    NotAManifest,
    TooLarge,
    NotUtf8,
    Missing(&'static str),
    Bad(&'static str),
    NoSignature,
    BadSignature,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::NotAManifest => write!(f, "not an update manifest"),
            Error::TooLarge => write!(f, "manifest too large"),
            Error::NotUtf8 => write!(f, "manifest is not UTF-8"),
            Error::Missing(k) => write!(f, "manifest lacks {k}"),
            Error::Bad(k) => write!(f, "manifest has a bad {k}"),
            Error::NoSignature => write!(f, "manifest is not signed"),
            Error::BadSignature => write!(f, "manifest signature does not verify"),
        }
    }
}

/// One release of one device's firmware.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Manifest {
    pub device: String,
    pub channel: String,
    pub build: u32,
    pub version: String,
    pub commit: String,
    /// RFC 3339 UTC, informational.
    pub date: String,
    /// File name under `/v1/files/{device}/{build}/`.
    pub file: String,
    pub size: u64,
    pub sha256: [u8; 32],
    /// Quran pack versions the build reads (inclusive); 0 / `u16::MAX` when
    /// the manifest does not say.
    pub pack_min: u16,
    pub pack_max: u16,
    pub notes: String,
}

/// A line value must stay on one line and hold no control characters
/// (the server refuses those).
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// A path-safe name: `[A-Za-z0-9._-]`, not starting with a dot.
pub fn is_safe_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && !s.starts_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

/// A device or channel id: `[a-z0-9-]{1,32}`.
pub fn is_safe_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Manifest {
    /// The unsigned text: [`HEADER`] and `key=value` lines, each ending in a
    /// newline, ready for [`sign`].
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{HEADER}");
        let _ = writeln!(out, "device={}", one_line(&self.device));
        let _ = writeln!(out, "channel={}", one_line(&self.channel));
        let _ = writeln!(out, "build={}", self.build);
        let _ = writeln!(out, "version={}", one_line(&self.version));
        let _ = writeln!(out, "commit={}", one_line(&self.commit));
        let _ = writeln!(out, "date={}", one_line(&self.date));
        let _ = writeln!(out, "file={}", one_line(&self.file));
        let _ = writeln!(out, "size={}", self.size);
        let _ = writeln!(out, "sha256={}", hex(&self.sha256));
        let _ = writeln!(out, "pack_min={}", self.pack_min);
        let _ = writeln!(out, "pack_max={}", self.pack_max);
        if !self.notes.is_empty() {
            let _ = writeln!(out, "notes={}", one_line(&self.notes));
        }
        out
    }

    /// Parse the unsigned part (no `sig=` line allowed in it).
    pub fn parse_unsigned(text: &str) -> Result<Manifest, Error> {
        let mut lines = text.split('\n');
        if lines.next().map(|l| l.trim_end_matches('\r')) != Some(HEADER) {
            return Err(Error::NotAManifest);
        }
        let mut m = Manifest { pack_max: u16::MAX, ..Manifest::default() };
        let (mut device, mut channel, mut build, mut version, mut file, mut size, mut sha) = (false, false, false, false, false, false, false);
        for line in lines {
            let line = line.trim_end_matches('\r');
            let Some((k, v)) = line.split_once('=') else { continue };
            match k {
                "device" => {
                    if !is_safe_id(v) {
                        return Err(Error::Bad("device"));
                    }
                    m.device = v.into();
                    device = true;
                }
                "channel" => {
                    if !is_safe_id(v) {
                        return Err(Error::Bad("channel"));
                    }
                    m.channel = v.into();
                    channel = true;
                }
                "build" => {
                    m.build = v.parse().map_err(|_| Error::Bad("build"))?;
                    build = true;
                }
                "version" => {
                    m.version = v.into();
                    version = true;
                }
                "commit" => m.commit = v.into(),
                "date" => m.date = v.into(),
                "file" => {
                    if !is_safe_name(v) {
                        return Err(Error::Bad("file"));
                    }
                    m.file = v.into();
                    file = true;
                }
                "size" => {
                    m.size = v.parse().map_err(|_| Error::Bad("size"))?;
                    size = true;
                }
                "sha256" => {
                    m.sha256 = parse_hex(v).ok_or(Error::Bad("sha256"))?;
                    sha = true;
                }
                "pack_min" => m.pack_min = v.parse().map_err(|_| Error::Bad("pack_min"))?,
                "pack_max" => m.pack_max = v.parse().map_err(|_| Error::Bad("pack_max"))?,
                "notes" => m.notes = v.into(),
                // The signature line ends the signed part; it cannot be in it.
                "sig" => return Err(Error::Bad("sig")),
                _ => {}
            }
        }
        for (ok, key) in [(device, "device"), (channel, "channel"), (build, "build"), (version, "version"), (file, "file"), (size, "size"), (sha, "sha256")] {
            if !ok {
                return Err(Error::Missing(key));
            }
        }
        Ok(m)
    }
}

/// Split a signed manifest into the signed bytes and the signature.
pub fn split_signed(bytes: &[u8]) -> Result<(&[u8], [u8; 64]), Error> {
    if bytes.len() > MAX_LEN {
        return Err(Error::TooLarge);
    }
    let marker = b"\nsig=";
    let at = bytes.windows(marker.len()).rposition(|w| w == marker).ok_or(Error::NoSignature)?;
    let signed = &bytes[..at + 1];
    let rest = core::str::from_utf8(&bytes[at + marker.len()..]).map_err(|_| Error::NotUtf8)?;
    let sig = parse_hex(rest.trim_end_matches(['\n', '\r'])).ok_or(Error::Bad("sig"))?;
    Ok((signed, sig))
}

/// Parse a signed manifest and check its signature against any of `keys`.
pub fn verify(bytes: &[u8], keys: &[[u8; 32]]) -> Result<Manifest, Error> {
    if !bytes.starts_with(HEADER.as_bytes()) {
        return Err(Error::NotAManifest);
    }
    let (signed, sig) = split_signed(bytes)?;
    let sig = ed25519_compact::Signature::from_slice(&sig).map_err(|_| Error::BadSignature)?;
    let good = keys.iter().any(|k| ed25519_compact::PublicKey::from_slice(k).map(|pk| pk.verify(signed, &sig).is_ok()).unwrap_or(false));
    if !good {
        return Err(Error::BadSignature);
    }
    Manifest::parse_unsigned(core::str::from_utf8(signed).map_err(|_| Error::NotUtf8)?)
}

/// Sign an unsigned manifest text (as [`Manifest::to_text`] writes it) with
/// the 32-byte Ed25519 seed; returns the complete signed manifest.
pub fn sign(unsigned: &str, seed: &[u8; 32]) -> String {
    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new(*seed));
    let mut text = String::from(unsigned);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let sig = kp.sk.sign(text.as_bytes(), None);
    let _ = writeln!(text, "sig={}", hex(sig.as_ref()));
    text
}

/// The public key of a seed.
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new(*seed));
    *kp.pk
}

/// What a device makes of the newest manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not newer than what runs.
    UpToDate,
    /// Newer, and it reads the pack on the card: offer it.
    Newer,
    /// Newer, but it needs a pack version the card does not have.
    NeedsPack { min: u16, max: u16 },
    /// The manifest is for another device or channel (a misconfigured
    /// server): never install it.
    Mismatch,
}

pub fn verdict(m: &Manifest, device: &str, channel: &str, current_build: u32, pack_version: u16) -> Verdict {
    if m.device != device || m.channel != channel {
        return Verdict::Mismatch;
    }
    if m.build <= current_build {
        return Verdict::UpToDate;
    }
    if pack_version < m.pack_min || pack_version > m.pack_max {
        return Verdict::NeedsPack { min: m.pack_min, max: m.pack_max };
    }
    Verdict::Newer
}

/// Check this build's signature and hash code against published test
/// vectors (RFC 8032 test 1, FIPS 180 "abc"). A device runs it before
/// trusting any manifest: a compiler that miscompiled the arithmetic must
/// make updates fail loudly, not quietly.
pub fn self_test() -> bool {
    const PK: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    const SIG: &str = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b";
    let (Some(pk), Some(sig)) = (parse_hex::<32>(PK), parse_hex::<64>(SIG)) else { return false };
    let Ok(pk) = ed25519_compact::PublicKey::from_slice(&pk) else { return false };
    let Ok(sig) = ed25519_compact::Signature::from_slice(&sig) else { return false };
    let good = pk.verify(b"", &sig).is_ok();
    // One flipped bit must fail.
    let mut bad = *sig;
    bad[0] ^= 1;
    let rejects = ed25519_compact::Signature::from_slice(&bad).map(|b| pk.verify(b"", &b).is_err()).unwrap_or(true);
    let sha = hex(&sha256(b"abc")) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    good && rejects && sha
}

// ------------------------------------------------------------------- hashing

/// Streaming SHA-256 of a download.
#[derive(Clone, Default)]
pub struct Hasher(sha2::Sha256);

impl Hasher {
    pub fn new() -> Self {
        Hasher(sha2::Sha256::new())
    }
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }
    pub fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Hasher::new();
    h.update(data);
    h.finish()
}

// ----------------------------------------------------------------------- hex

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
    s
}

/// Exactly `2 * N` hex digits (either case).
pub fn parse_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let b = s.as_bytes();
    if b.len() != N * 2 {
        return None;
    }
    let nib = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut out = [0u8; N];
    for i in 0..N {
        out[i] = nib(b[2 * i])? << 4 | nib(b[2 * i + 1])?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec::Vec;

    const SEED: [u8; 32] = [7; 32];

    fn sample() -> Manifest {
        Manifest {
            device: "x4pro".into(),
            channel: "stable".into(),
            build: 123,
            version: "0.2.123".into(),
            commit: "2bab77c".into(),
            date: "2026-10-31T12:00:00Z".into(),
            file: "firmware.bin".into(),
            size: 734_512,
            sha256: sha256(b"firmware"),
            pack_min: 2,
            pack_max: 3,
            notes: "Wi-Fi updates\nand a\tclock".into(),
        }
    }

    #[test]
    fn sign_and_verify() {
        let m = sample();
        let text = sign(&m.to_text(), &SEED);
        assert!(text.starts_with("midad-ota 1\ndevice=x4pro\n"));
        assert!(text.contains("notes=Wi-Fi updates and a clock\n"), "notes stay on one line");
        let key = public_key(&SEED);
        let got = verify(text.as_bytes(), &[key]).unwrap();
        assert_eq!(got.build, 123);
        assert_eq!(got.sha256, m.sha256);
        assert_eq!(got.notes, "Wi-Fi updates and a clock");
        assert_eq!((got.pack_min, got.pack_max), (2, 3));
        // Without the trailing newline after the signature, and with CRLF.
        assert!(verify(text.trim_end().as_bytes(), &[key]).is_ok());
        // A second key in the list still lets the right one match.
        assert!(verify(text.as_bytes(), &[[1; 32], key]).is_ok());
    }

    #[test]
    fn tampering_is_caught() {
        let text = sign(&sample().to_text(), &SEED);
        let key = public_key(&SEED);
        let forged = text.replace("build=123", "build=999");
        assert_eq!(verify(forged.as_bytes(), &[key]), Err(Error::BadSignature));
        let other = public_key(&[8; 32]);
        assert_eq!(verify(text.as_bytes(), &[other]), Err(Error::BadSignature));
        // A line slipped in after the signature is not covered and not accepted.
        let appended = format!("{text}build=999\n");
        assert!(verify(appended.as_bytes(), &[key]).is_err());
        let unsigned = sample().to_text();
        assert_eq!(verify(unsigned.as_bytes(), &[key]), Err(Error::NoSignature));
        assert_eq!(verify(b"<html>502</html>", &[key]), Err(Error::NotAManifest));
        let huge: Vec<u8> = text.bytes().chain(core::iter::repeat_n(b'x', MAX_LEN)).collect();
        assert_eq!(verify(&huge, &[key]), Err(Error::TooLarge));
    }

    #[test]
    fn parse_rules() {
        let ok = "midad-ota 1\ndevice=kobo\nchannel=stable\nbuild=5\nversion=0.2.5\nfile=KoboRoot.tgz\nsize=10\nsha256=" ;
        let full = format!("{ok}{}\nfuture_key=whatever\n", hex(&[0xab; 32]));
        let m = Manifest::parse_unsigned(&full).unwrap();
        assert_eq!((m.device.as_str(), m.build, m.size), ("kobo", 5, 10));
        assert_eq!((m.pack_min, m.pack_max), (0, u16::MAX), "absent pack range means any pack");
        assert_eq!(Manifest::parse_unsigned(&full.replace("device=kobo", "device=../x")), Err(Error::Bad("device")));
        assert_eq!(Manifest::parse_unsigned(&full.replace("file=KoboRoot.tgz", "file=../../etc/passwd")), Err(Error::Bad("file")));
        assert_eq!(Manifest::parse_unsigned(&full.replace("build=5\n", "")), Err(Error::Missing("build")));
        assert_eq!(Manifest::parse_unsigned(&full.replace("build=5", "build=-1")), Err(Error::Bad("build")));
        assert_eq!(Manifest::parse_unsigned("midad-ota 2\n"), Err(Error::NotAManifest));
        let crlf = full.replace('\n', "\r\n");
        assert_eq!(Manifest::parse_unsigned(&crlf).unwrap(), m);
    }

    #[test]
    fn verdicts() {
        let m = sample();
        assert_eq!(verdict(&m, "x4pro", "stable", 122, 3), Verdict::Newer);
        assert_eq!(verdict(&m, "x4pro", "stable", 123, 3), Verdict::UpToDate);
        assert_eq!(verdict(&m, "x4pro", "stable", 500, 3), Verdict::UpToDate);
        assert_eq!(verdict(&m, "x4pro", "stable", 0, 4), Verdict::NeedsPack { min: 2, max: 3 });
        assert_eq!(verdict(&m, "x4pro", "stable", 0, 1), Verdict::NeedsPack { min: 2, max: 3 });
        assert_eq!(verdict(&m, "x4c", "stable", 0, 3), Verdict::Mismatch);
        assert_eq!(verdict(&m, "x4pro", "beta", 0, 3), Verdict::Mismatch);
    }

    #[test]
    fn hex_and_hash() {
        assert_eq!(hex(&[0, 1, 0xfe, 0xff]), "0001feff");
        assert_eq!(parse_hex::<2>("ABcd"), Some([0xab, 0xcd]));
        assert_eq!(parse_hex::<2>("abc"), None);
        assert_eq!(parse_hex::<2>("abzz"), None);
        // NIST test vector.
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let mut h = Hasher::new();
        h.update(b"a");
        h.update(b"bc");
        assert_eq!(h.finish(), sha256(b"abc"));
    }

    #[test]
    fn self_test_passes() {
        assert!(self_test());
    }

    #[test]
    fn build_identity_is_sane() {
        const { assert!(TIME_FLOOR > 1_700_000_000) };
        assert!(!VERSION.is_empty());
        assert_eq!(parse_u64(Some("123")), 123);
        assert_eq!(parse_u64(Some("12a")), 0);
        assert_eq!(parse_u64(None), 0);
    }
}
