//! Runtime configuration, read once from the environment at startup.

use std::path::PathBuf;

use ed25519_dalek::VerifyingKey;

/// The time-zone lookup used when `GEOIP_URL` is not set.
pub const DEFAULT_GEOIP_URL: &str = "http://ip-api.com/json/{ip}?fields=status,timezone";

/// Release files larger than this are refused with 413.
pub const DEFAULT_MAX_FILE_SIZE: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Config {
    /// TCP port to listen on (`PORT`).
    pub port: u16,
    /// Root of all persistent state (`DATA_DIR`).
    pub data_dir: PathBuf,
    /// Bearer token for the upload endpoints (`RELEASE_TOKEN`). `None`
    /// disables uploads.
    pub release_token: Option<String>,
    /// When set, a manifest is published only if its signature verifies
    /// with this key (`OTA_PUBLIC_KEY`).
    pub public_key: Option<VerifyingKey>,
    /// Newest build directories kept per device when pruning (`KEEP_BUILDS`).
    pub keep_builds: usize,
    /// Time-zone lookup URL with an `{ip}` placeholder (`GEOIP_URL`). `None`
    /// disables the lookup.
    pub geoip_url: Option<String>,
    /// Where the TZif zone files live (the tzdata package installs them here).
    pub zoneinfo_dir: PathBuf,
    /// Largest release file accepted, in bytes.
    pub max_file_size: u64,
}

impl Config {
    /// The built-in defaults, storing under `data_dir`: no token, no key and
    /// no geo lookup. Tests start from this.
    pub fn new(data_dir: impl Into<PathBuf>) -> Config {
        Config {
            port: 8080,
            data_dir: data_dir.into(),
            release_token: None,
            public_key: None,
            keep_builds: 10,
            geoip_url: None,
            zoneinfo_dir: PathBuf::from("/usr/share/zoneinfo"),
            max_file_size: DEFAULT_MAX_FILE_SIZE,
        }
    }

    /// Reads the configuration from the process environment.
    pub fn from_env() -> Result<Config, String> {
        Config::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the configuration from any source of variables.
    pub fn from_lookup(var: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        // An empty value counts as unset: Railway's variable editor makes it
        // easy to leave one blank. GEOIP_URL is the exception (see below).
        let get = |name: &str| {
            var(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };

        let mut config = Config::new(get("DATA_DIR").unwrap_or_else(|| "/data".to_owned()));
        if let Some(port) = get("PORT") {
            config.port = port
                .parse()
                .map_err(|_| format!("PORT must be a port number, got {port:?}"))?;
        }
        config.release_token = get("RELEASE_TOKEN");
        if let Some(key) = get("OTA_PUBLIC_KEY") {
            config.public_key = Some(parse_public_key(&key)?);
        }
        if let Some(keep) = get("KEEP_BUILDS") {
            config.keep_builds = match keep.parse() {
                Ok(n) if n >= 1 => n,
                _ => {
                    return Err(format!(
                        "KEEP_BUILDS must be a whole number of at least 1, got {keep:?}"
                    ))
                }
            };
        }
        // Unset means the default service; set but empty turns the lookup off.
        config.geoip_url = match var("GEOIP_URL") {
            None => Some(DEFAULT_GEOIP_URL.to_owned()),
            Some(url) if url.trim().is_empty() => None,
            Some(url) => Some(parse_geoip_url(url.trim())?),
        };
        Ok(config)
    }
}

/// An Ed25519 public key given as 64 hex characters (the raw 32 bytes).
pub fn parse_public_key(text: &str) -> Result<VerifyingKey, String> {
    let bytes: [u8; 32] = hex::decode(text)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("OTA_PUBLIC_KEY must be 64 hex characters (a raw 32-byte Ed25519 public key)")?;
    let key = VerifyingKey::from_bytes(&bytes)
        .map_err(|_| "OTA_PUBLIC_KEY is not a valid Ed25519 public key".to_owned())?;
    if key.is_weak() {
        return Err("OTA_PUBLIC_KEY is a weak (small-order) Ed25519 key".to_owned());
    }
    Ok(key)
}

fn parse_geoip_url(url: &str) -> Result<String, String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("GEOIP_URL must start with http:// or https://".to_owned());
    }
    // Without the placeholder every lookup would return the server's own zone.
    if !url.contains("{ip}") {
        return Err("GEOIP_URL must contain {ip}, the address to look up".to_owned());
    }
    Ok(url.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config(vars: &[(&str, &str)]) -> Result<Config, String> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        Config::from_lookup(|name| vars.get(name).cloned())
    }

    #[test]
    fn defaults() {
        let config = config(&[]).unwrap();
        assert_eq!(config.port, 8080);
        assert_eq!(config.data_dir, PathBuf::from("/data"));
        assert_eq!(config.release_token, None);
        assert!(config.public_key.is_none());
        assert_eq!(config.keep_builds, 10);
        assert_eq!(config.geoip_url.as_deref(), Some(DEFAULT_GEOIP_URL));
    }

    #[test]
    fn reads_every_variable() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[9; 32]).verifying_key();
        let config = config(&[
            ("PORT", "3000"),
            ("DATA_DIR", "/tmp/ota"),
            ("RELEASE_TOKEN", " secret \n"),
            ("OTA_PUBLIC_KEY", &hex::encode(key.as_bytes())),
            ("KEEP_BUILDS", "4"),
            ("GEOIP_URL", "https://geo.example/{ip}"),
        ])
        .unwrap();
        assert_eq!(config.port, 3000);
        assert_eq!(config.data_dir, PathBuf::from("/tmp/ota"));
        assert_eq!(config.release_token.as_deref(), Some("secret"));
        assert_eq!(config.public_key, Some(key));
        assert_eq!(config.keep_builds, 4);
        assert_eq!(
            config.geoip_url.as_deref(),
            Some("https://geo.example/{ip}")
        );
    }

    #[test]
    fn empty_values() {
        let config = config(&[
            ("RELEASE_TOKEN", ""),
            ("OTA_PUBLIC_KEY", " "),
            ("GEOIP_URL", ""),
        ])
        .unwrap();
        assert_eq!(config.release_token, None);
        assert!(config.public_key.is_none());
        assert_eq!(
            config.geoip_url, None,
            "an empty GEOIP_URL disables the lookup"
        );
    }

    #[test]
    fn bad_values_are_errors() {
        assert!(config(&[("PORT", "http")]).is_err());
        assert!(config(&[("KEEP_BUILDS", "0")]).is_err());
        assert!(config(&[("KEEP_BUILDS", "-3")]).is_err());
        assert!(config(&[("OTA_PUBLIC_KEY", "abcd")]).is_err());
        assert!(config(&[("OTA_PUBLIC_KEY", &"zz".repeat(32))]).is_err());
        // The identity point is a valid encoding but a weak key.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert!(config(&[("OTA_PUBLIC_KEY", &hex::encode(identity))]).is_err());
        assert!(config(&[("GEOIP_URL", "http://geo.example/json")]).is_err());
        assert!(config(&[("GEOIP_URL", "geo.example/{ip}")]).is_err());
    }
}
