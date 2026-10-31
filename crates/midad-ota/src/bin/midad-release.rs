//! `midad-release`: make and check signed update manifests.
//!
//! ```text
//! midad-release keygen --out out/keys/ota-signing.key     new release key (hex seed, mode 600)
//! midad-release pubkey --key-env OTA_SIGNING_KEY          public key of a seed
//! midad-release manifest --device x4pro --build 123 --version 0.2.123 --commit abc1234 \
//!     --file firmware/.pio/build/x4pro/firmware.bin --pack-min 2 --pack-max 3 \
//!     --key-env OTA_SIGNING_KEY --out out/release/x4pro.manifest
//! midad-release verify --manifest out/release/x4pro.manifest --file firmware.bin
//! ```
//!
//! CI runs `manifest` for every device after the tests pass on main and
//! uploads the file and the manifest to the update server. The seed never
//! leaves CI's secret store (and the copy the release key was made from).

use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use midad_ota::{hex, parse_hex, public_key, sha256, sign, verify, Manifest, CHANNEL_STABLE};

#[derive(Parser)]
#[command(about = "Make and check signed Midad update manifests")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args)]
struct KeyArgs {
    /// File holding the 64-hex-digit Ed25519 seed.
    #[arg(long, conflicts_with = "key_env")]
    key_file: Option<PathBuf>,
    /// Environment variable holding the seed (CI secrets).
    #[arg(long)]
    key_env: Option<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a new release key: writes the seed, prints the public key.
    Keygen {
        #[arg(long)]
        out: PathBuf,
    },
    /// Print the public key of a seed.
    Pubkey {
        #[command(flatten)]
        key: KeyArgs,
    },
    /// Write a signed manifest for a release file.
    Manifest {
        #[arg(long)]
        device: String,
        #[arg(long, default_value = CHANNEL_STABLE)]
        channel: String,
        #[arg(long)]
        build: u32,
        #[arg(long)]
        version: String,
        #[arg(long, default_value = "")]
        commit: String,
        /// RFC 3339 UTC; default: now.
        #[arg(long)]
        date: Option<String>,
        /// The release file (size and SHA-256 are taken from it).
        #[arg(long)]
        file: PathBuf,
        /// Name on the server; default: the file's own name.
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value_t = 0)]
        pack_min: u16,
        #[arg(long, default_value_t = u16::MAX)]
        pack_max: u16,
        #[arg(long, default_value = "")]
        notes: String,
        #[command(flatten)]
        key: KeyArgs,
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify a manifest (and optionally the file it describes).
    Verify {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        file: Option<PathBuf>,
        /// Public key (hex); default: the release keys compiled in.
        #[arg(long)]
        key: Option<String>,
    },
}

fn read_seed(k: &KeyArgs) -> Result<[u8; 32], String> {
    let text = match (&k.key_file, &k.key_env) {
        (Some(p), _) => fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?,
        (None, Some(var)) => std::env::var(var).map_err(|_| format!("${var} is not set"))?,
        (None, None) => return Err("pass --key-file or --key-env".into()),
    };
    parse_hex::<32>(text.trim()).ok_or_else(|| "the seed must be 64 hex digits".into())
}

/// Seconds since the epoch as RFC 3339 UTC (no external date crate).
fn rfc3339_now() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60)
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::Keygen { out } => {
            if out.exists() {
                return Err(format!("{} exists; refusing to overwrite a key", out.display()));
            }
            let mut seed = [0u8; 32];
            let mut f = fs::File::open("/dev/urandom").map_err(|e| format!("/dev/urandom: {e}"))?;
            std::io::Read::read_exact(&mut f, &mut seed).map_err(|e| e.to_string())?;
            if let Some(dir) = out.parent() {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            let mut file = opts.open(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            writeln!(file, "{}", hex(&seed)).map_err(|e| e.to_string())?;
            println!("{}", hex(&public_key(&seed)));
        }
        Cmd::Pubkey { key } => println!("{}", hex(&public_key(&read_seed(&key)?))),
        Cmd::Manifest { device, channel, build, version, commit, date, file, name, pack_min, pack_max, notes, key, out } => {
            let seed = read_seed(&key)?;
            let bytes = fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let name = match name {
                Some(n) => n,
                None => file.file_name().and_then(|n| n.to_str()).ok_or("the file needs a name")?.to_string(),
            };
            if !midad_ota::is_safe_name(&name) || !midad_ota::is_safe_id(&device) || !midad_ota::is_safe_id(&channel) {
                return Err("device, channel and file name must be plain ids".into());
            }
            let m = Manifest {
                device,
                channel,
                build,
                version,
                commit,
                date: date.unwrap_or_else(rfc3339_now),
                file: name,
                size: bytes.len() as u64,
                sha256: sha256(&bytes),
                pack_min,
                pack_max,
                notes,
            };
            let text = sign(&m.to_text(), &seed);
            // Check our own output before anything ships it.
            verify(text.as_bytes(), &[public_key(&seed)]).map_err(|e| format!("self-check failed: {e}"))?;
            if let Some(dir) = out.parent() {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            fs::write(&out, &text).map_err(|e| format!("{}: {e}", out.display()))?;
            eprintln!("{}: {} build {} ({} bytes, sha256 {})", out.display(), m.device, m.build, m.size, &hex(&m.sha256)[..16]);
        }
        Cmd::Verify { manifest, file, key } => {
            let bytes = fs::read(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
            let keys: Vec<[u8; 32]> = match key {
                Some(k) => vec![parse_hex::<32>(k.trim()).ok_or("the key must be 64 hex digits")?],
                None => midad_ota::keys::RELEASE.to_vec(),
            };
            let m = verify(&bytes, &keys).map_err(|e| e.to_string())?;
            if let Some(f) = file {
                let data = fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?;
                if data.len() as u64 != m.size || sha256(&data) != m.sha256 {
                    return Err(format!("{} does not match the manifest", f.display()));
                }
            }
            println!("ok: {} {} build {} version {} ({} bytes)", m.device, m.channel, m.build, m.version, m.size);
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("midad-release: {e}");
            ExitCode::FAILURE
        }
    }
}
