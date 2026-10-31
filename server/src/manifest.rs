//! The manifest: the small signed text file a device downloads to learn
//! about the newest build for it.
//!
//! ```text
//! midad-ota 1
//! device=x4pro
//! channel=stable
//! build=123
//! version=0.2.123
//! file=firmware.bin
//! size=734512
//! sha256=<64 lowercase hex>
//! sig=<128 lowercase hex: Ed25519 signature>
//! ```
//!
//! The first line is exactly `midad-ota 1`, then `key=value` lines in any
//! order, and the last line is `sig=`. The signature covers every byte before
//! the `sig=` line. The parser is strict on purpose: whatever the server
//! accepts, the small parsers on the devices must be able to read.

use std::fmt;

use ed25519_dalek::{Signature, VerifyingKey};

use crate::storage::{is_valid_file_name, is_valid_name, parse_u32, parse_u64};

/// The first line of every manifest.
pub const HEADER: &str = "midad-ota 1";

/// The fields the server understands; other keys are allowed and ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub device: String,
    pub channel: String,
    pub build: u32,
    pub version: String,
    pub commit: Option<String>,
    pub date: Option<String>,
    pub file: String,
    pub size: u64,
    pub sha256: String,
    /// Content-pack versions the build can read (inclusive).
    pub pack_min: Option<u16>,
    pub pack_max: Option<u16>,
    pub notes: Option<String>,
    /// Length of the signed part: everything before the `sig=` line.
    signed_len: usize,
    signature: [u8; 64],
}

/// Why a manifest was refused, worded for whoever uploaded it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestError(String);

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ManifestError {}

fn error(message: impl Into<String>) -> ManifestError {
    ManifestError(message.into())
}

/// `len` characters of lowercase hex.
pub fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Manifest {
    /// Parses and validates a manifest. The signature is checked separately,
    /// with [`Manifest::verify`].
    pub fn parse(bytes: &[u8]) -> Result<Manifest, ManifestError> {
        let text = std::str::from_utf8(bytes).map_err(|_| error("manifest is not valid UTF-8"))?;
        if text.contains('\r') {
            return Err(error("manifest must use LF line endings (found a CR)"));
        }
        // One newline after the sig line is optional; nothing else may follow it.
        let body = text.strip_suffix('\n').unwrap_or(text);
        let lines: Vec<&str> = body.split('\n').collect();
        if lines[0] != HEADER {
            return Err(error(format!("the first line must be `{HEADER}`")));
        }
        let [_, fields @ .., sig_line] = lines.as_slice() else {
            return Err(error("the last line must be sig=<signature>"));
        };
        let sig_hex = sig_line
            .strip_prefix("sig=")
            .ok_or_else(|| error("the last line must be sig=<signature>"))?;
        if !is_lower_hex(sig_hex, 128) {
            return Err(error("sig must be 128 lowercase hex characters"));
        }
        let mut signature = [0; 64];
        hex::decode_to_slice(sig_hex, &mut signature).expect("checked to be hex");
        // The signed part ends with the newline that ends the line before `sig=`.
        let signed_len = body.len() - sig_line.len();

        let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(fields.len());
        for (index, line) in fields.iter().enumerate() {
            let at = |problem: &str| error(format!("line {}: {problem}", index + 2));
            if line.chars().any(char::is_control) {
                return Err(at("control characters are not allowed"));
            }
            let (key, value) = line
                .split_once('=')
                .ok_or_else(|| at("expected key=value"))?;
            let key_ok = !key.is_empty()
                && key.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                });
            if !key_ok {
                return Err(at("keys are lowercase letters, digits, '_' and '-'"));
            }
            if key == "sig" {
                return Err(at("sig= must be the last line"));
            }
            if pairs.iter().any(|&(seen, _)| seen == key) {
                return Err(at(&format!("duplicate key {key}")));
            }
            pairs.push((key, value));
        }

        let get = |key: &str| pairs.iter().find(|&&(k, _)| k == key).map(|&(_, v)| v);
        let required =
            |key: &str| get(key).ok_or_else(|| error(format!("missing required key {key}")));
        let optional = |key: &str| get(key).filter(|v| !v.is_empty()).map(str::to_owned);
        // Pack versions are 16-bit on the devices.
        let optional_u16 = |key: &str| {
            get(key)
                .map(|v| {
                    parse_u32(v)
                        .and_then(|n| u16::try_from(n).ok())
                        .ok_or_else(|| {
                            error(format!("{key} must be a whole number from 0 to 65535"))
                        })
                })
                .transpose()
        };

        let device = required("device")?;
        if !is_valid_name(device) {
            return Err(error("device must match [a-z0-9-]{1,32}"));
        }
        let channel = required("channel")?;
        if !is_valid_name(channel) {
            return Err(error("channel must match [a-z0-9-]{1,32}"));
        }
        let build = parse_u32(required("build")?)
            .ok_or_else(|| error("build must be a whole number (u32, no leading zeros)"))?;
        let version = required("version")?;
        if version.is_empty() {
            return Err(error("version must not be empty"));
        }
        let file = required("file")?;
        if !is_valid_file_name(file) {
            return Err(error(
                "file must match [A-Za-z0-9._-]{1,64} and not start with '.'",
            ));
        }
        let size = parse_u64(required("size")?)
            .ok_or_else(|| error("size must be a whole number of bytes"))?;
        let sha256 = required("sha256")?;
        if !is_lower_hex(sha256, 64) {
            return Err(error("sha256 must be 64 lowercase hex characters"));
        }
        let pack_min = optional_u16("pack_min")?;
        let pack_max = optional_u16("pack_max")?;
        if let (Some(min), Some(max)) = (pack_min, pack_max) {
            if min > max {
                return Err(error("pack_min is greater than pack_max"));
            }
        }

        Ok(Manifest {
            device: device.to_owned(),
            channel: channel.to_owned(),
            build,
            version: version.to_owned(),
            commit: optional("commit"),
            date: optional("date"),
            file: file.to_owned(),
            size,
            sha256: sha256.to_owned(),
            pack_min,
            pack_max,
            notes: optional("notes"),
            signed_len,
            signature,
        })
    }

    /// Checks the `sig=` line against `key`. `bytes` must be the text this
    /// manifest was parsed from.
    pub fn verify(&self, bytes: &[u8], key: &VerifyingKey) -> Result<(), ManifestError> {
        let signed = bytes
            .get(..self.signed_len)
            .ok_or_else(|| error("manifest text does not match the parsed manifest"))?;
        // Strict verification also refuses malleable (non-canonical) signatures.
        key.verify_strict(signed, &Signature::from_bytes(&self.signature))
            .map_err(|_| error("signature does not verify with the server's OTA_PUBLIC_KEY"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    const SHA: &str = "6f1ed002ab5595859014ebf0951522d9a7a3e4b7d5d3e0d7f6c1e2b4a1c9d8e7";

    fn unsigned() -> String {
        format!(
            "midad-ota 1\ndevice=x4pro\nchannel=stable\nbuild=123\nversion=0.2.123\n\
             commit=2bab77c\ndate=2026-10-31T12:00:00Z\nfile=firmware.bin\nsize=734512\n\
             sha256={SHA}\npack_min=2\npack_max=3\nnotes=First release\n"
        )
    }

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[1; 32])
    }

    fn sign(unsigned: &str, key: &SigningKey) -> String {
        format!(
            "{unsigned}sig={}\n",
            hex::encode(key.sign(unsigned.as_bytes()).to_bytes())
        )
    }

    /// `unsigned` with a well-formed but meaningless signature.
    fn dummy_signed(unsigned: &str) -> String {
        format!("{unsigned}sig={}\n", "0".repeat(128))
    }

    #[test]
    fn parses_every_field() {
        let m = Manifest::parse(sign(&unsigned(), &key()).as_bytes()).unwrap();
        assert_eq!(m.device, "x4pro");
        assert_eq!(m.channel, "stable");
        assert_eq!(m.build, 123);
        assert_eq!(m.version, "0.2.123");
        assert_eq!(m.commit.as_deref(), Some("2bab77c"));
        assert_eq!(m.date.as_deref(), Some("2026-10-31T12:00:00Z"));
        assert_eq!(m.file, "firmware.bin");
        assert_eq!(m.size, 734_512);
        assert_eq!(m.sha256, SHA);
        assert_eq!((m.pack_min, m.pack_max), (Some(2), Some(3)));
        assert_eq!(m.notes.as_deref(), Some("First release"));
    }

    #[test]
    fn optional_keys_may_be_missing_and_unknown_keys_are_ignored() {
        let text = dummy_signed(&format!(
            "midad-ota 1\nfile=fw.bin\nsize=1\nsha256={SHA}\nfuture-key=x=y\nbuild=0\n\
             version=1\nchannel=beta\ndevice=kobo\nnotes=\n"
        ));
        let m = Manifest::parse(text.as_bytes()).unwrap();
        assert_eq!(
            (m.device.as_str(), m.channel.as_str(), m.build),
            ("kobo", "beta", 0)
        );
        assert_eq!(
            (m.commit, m.date, m.notes, m.pack_min),
            (None, None, None, None)
        );
    }

    #[test]
    fn signature_covers_everything_before_the_sig_line() {
        let key = key();
        let text = sign(&unsigned(), &key);
        let m = Manifest::parse(text.as_bytes()).unwrap();
        m.verify(text.as_bytes(), &key.verifying_key()).unwrap();

        // The newline after sig= is optional and not signed.
        let bare = text.strip_suffix('\n').unwrap();
        Manifest::parse(bare.as_bytes())
            .unwrap()
            .verify(bare.as_bytes(), &key.verifying_key())
            .unwrap();

        let other = SigningKey::from_bytes(&[2; 32]).verifying_key();
        assert!(m.verify(text.as_bytes(), &other).is_err());

        let tampered = text.replace("First release", "First Release");
        let t = Manifest::parse(tampered.as_bytes()).unwrap();
        assert!(t.verify(tampered.as_bytes(), &key.verifying_key()).is_err());
    }

    #[test]
    fn rejects_malformed_manifests() {
        let good = unsigned();
        let cases: Vec<(String, &str)> = vec![
            (dummy_signed(&good).replace('\n', "\r\n"), "LF line endings"),
            (
                dummy_signed(&good.replacen("midad-ota 1", "midad-ota 2", 1)),
                "first line",
            ),
            (dummy_signed(&format!("\n{good}")), "first line"),
            (good.clone(), "last line must be sig="),
            ("midad-ota 1\n".to_owned(), "last line must be sig="),
            (
                format!("{}notes2=after\n", dummy_signed(&good)),
                "last line must be sig=",
            ),
            (
                format!("{}\n", dummy_signed(&good)),
                "last line must be sig=",
            ),
            (
                dummy_signed(&format!("{good}sig={}\n", "0".repeat(128))),
                "sig= must be the last line",
            ),
            (dummy_signed(&format!("{good}\n")), "expected key=value"),
            (
                dummy_signed(&format!("{good}no equals sign\n")),
                "expected key=value",
            ),
            (
                dummy_signed(&format!("{good}Notes=x\n")),
                "keys are lowercase",
            ),
            (dummy_signed(&format!("{good}=x\n")), "keys are lowercase"),
            (
                dummy_signed(&format!("{good}build=124\n")),
                "duplicate key build",
            ),
            (
                dummy_signed(&good.replace("notes=First", "notes=\tFirst")),
                "control characters",
            ),
            (
                dummy_signed(&good.replace("version=0.2.123\n", "")),
                "missing required key version",
            ),
            (
                dummy_signed(&good.replace("version=0.2.123", "version=")),
                "version must not be empty",
            ),
            (
                dummy_signed(&good.replace("device=x4pro", "device=X4")),
                "device must match",
            ),
            (
                dummy_signed(&good.replace("channel=stable", "channel=a/b")),
                "channel must match",
            ),
            (
                dummy_signed(&good.replace("build=123", "build=0123")),
                "build must be",
            ),
            (
                dummy_signed(&good.replace("build=123", "build=4294967296")),
                "build must be",
            ),
            (
                dummy_signed(&good.replace("file=firmware.bin", "file=../fw.bin")),
                "file must match",
            ),
            (
                dummy_signed(&good.replace("size=734512", "size=12.5")),
                "size must be",
            ),
            (
                dummy_signed(&good.replace(SHA, &SHA.to_uppercase())),
                "sha256 must be",
            ),
            (
                dummy_signed(&good.replace("pack_min=2", "pack_min=two")),
                "pack_min must be",
            ),
            (
                dummy_signed(&good.replace("pack_max=3", "pack_max=65536")),
                "pack_max must be a whole number from 0 to 65535",
            ),
            (
                dummy_signed(&good.replace("pack_min=2", "pack_min=4")),
                "greater than pack_max",
            ),
            (
                format!("{good}sig={}\n", "0".repeat(126)),
                "sig must be 128",
            ),
            (
                format!("{good}sig={}\n", "A".repeat(128)),
                "sig must be 128",
            ),
        ];
        for (text, expected) in cases {
            let err = Manifest::parse(text.as_bytes()).unwrap_err().to_string();
            assert!(
                err.contains(expected),
                "{text:?}: got {err:?}, expected {expected:?}"
            );
        }
        assert!(Manifest::parse(b"midad-ota 1\n\xff\n")
            .unwrap_err()
            .to_string()
            .contains("UTF-8"));
    }
}
