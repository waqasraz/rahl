//! Wi-Fi, the clock and updates on the Kobo, without the stock reader.
//!
//! Wi-Fi is up only while a request runs: the driver is loaded, the
//! stock firmware's `wpa_supplicant` started on a private config, an
//! address taken with `udhcpc`, and afterwards all of it is undone
//! again (KOReader's enable-wifi.sh, obtain-ip.sh and disable-wifi.sh do
//! the same steps). `wpa_supplicant` is driven through its control socket,
//! so nothing depends on `wpa_cli` being installed.
//!
//! rcS exports the board's names for these: `INTERFACE` (eth0 on the
//! Mini), `WIFI_MODULE` (dhd) and `PLATFORM` (the driver directory under
//! /drivers). On firmware 3.19.5761 the stock tools are wpa_supplicant and
//! wpa_cli 0.7.1 (`wext` driver only), busybox 1.22 udhcpc and dhcpcd 6.6.
//! Never suspend with the driver loaded: the kernel can hang.
//!
//! An update is the stock update mechanism: the signed `KoboRoot.tgz` goes
//! to `.kobo/`, and the launcher reboots so rcS unpacks it.

use std::fs;
use std::io;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use quran_core::app::{parse_networks, Network, UpdateInfo, WifiConfig};

use crate::sys::Log;
use crate::watchdog::{self, Phase};

const CTRL_DIR: &str = "/var/run/wpa_supplicant";
const CONF: &str = "/tmp/midad-wpa.conf";
pub const UPDATE_TARBALL: &str = "/mnt/onboard/.kobo/KoboRoot.tgz";

/// Run a command, wait at most `timeout`, return its stdout. The stock
/// tools come from the root file system; `LD_LIBRARY_PATH` (set for
/// nickel) is dropped as KOReader does.
fn run(log: &Log, cmd: &str, args: &[&str], timeout: Duration) -> io::Result<String> {
    let _phase = watchdog::enter(Phase::Net, 0);
    let mut child = Command::new(cmd).args(args).env_remove("LD_LIBRARY_PATH").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let start = Instant::now();
    loop {
        match child.try_wait()? {
            Some(status) => {
                let out = child.wait_with_output()?;
                let text = String::from_utf8_lossy(&out.stdout).to_string();
                if !status.success() {
                    let err = String::from_utf8_lossy(&out.stderr);
                    log.line(&format!("wifi: {cmd} {} -> {status}: {}", args.join(" "), err.trim()));
                    return Err(io::Error::other(format!("{cmd} failed ({status})")));
                }
                return Ok(text);
            }
            None if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                log.line(&format!("wifi: {cmd} {} timed out after {} s", args.join(" "), timeout.as_secs()));
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{cmd} timed out")));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn module_loaded(name: &str) -> bool {
    fs::read_to_string("/proc/modules").map(|m| m.lines().any(|l| l.split_whitespace().next() == Some(name))).unwrap_or(false)
}

/// A client of wpa_supplicant's control socket (one datagram per command).
struct Ctrl {
    sock: UnixDatagram,
    local: PathBuf,
}

impl Ctrl {
    fn open(iface: &str) -> io::Result<Ctrl> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let local = PathBuf::from(format!("/tmp/midad-wpa-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let _ = fs::remove_file(&local);
        let sock = UnixDatagram::bind(&local)?;
        let ctrl = Ctrl { sock, local };
        ctrl.sock.connect(Path::new(CTRL_DIR).join(iface))?;
        ctrl.sock.set_read_timeout(Some(Duration::from_secs(4)))?;
        Ok(ctrl)
    }

    fn cmd(&self, c: &str) -> io::Result<String> {
        let _phase = watchdog::enter(Phase::Net, 0);
        self.sock.send(c.as_bytes())?;
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = self.sock.recv(&mut buf)?;
            let s = String::from_utf8_lossy(&buf[..n]).to_string();
            // Unsolicited event messages start with "<level>"; we never
            // attach, but skip them if one arrives anyway.
            if !s.starts_with('<') {
                return Ok(s);
            }
        }
    }

    fn status(&self) -> io::Result<String> {
        self.cmd("STATUS")
    }
}

impl Drop for Ctrl {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.local);
    }
}

/// Only reuse a connection with an authenticated link and an address.
fn has_connection(status: &str, ssid: &str) -> bool {
    let field = |key: &str| status.lines().find_map(|line| line.strip_prefix(key));
    field("wpa_state=") == Some("COMPLETED")
        && field("ssid=").is_some_and(|value| ssid_matches(value, ssid))
        && field("ip_address=").is_some_and(|ip| !ip.is_empty() && ip != "0.0.0.0")
}

/// After DHCP: the link is up on `ssid`, and an address the supplicant
/// reports is a real one. Unlike [`has_connection`], a missing
/// `ip_address=` line passes (DHCP just succeeded; some supplicants don't
/// report it).
fn joined_after_dhcp(status: &str, ssid: &str) -> bool {
    let field = |key: &str| status.lines().find_map(|line| line.strip_prefix(key));
    field("wpa_state=") == Some("COMPLETED")
        && field("ssid=").is_some_and(|value| ssid_matches(value, ssid))
        && field("ip_address=").is_none_or(|ip| !ip.is_empty() && ip != "0.0.0.0")
}

/// `STATUS` reports the SSID through `wpa_ssid_txt`, which in 0.7.1 writes
/// each byte outside printable ASCII as `_` (newer ones use `\xNN`). So a
/// `_` there matches `_` or any such byte, one for one.
fn ssid_matches(reported: &str, ssid: &str) -> bool {
    let (r, s) = (reported.as_bytes(), ssid.as_bytes());
    // 0.7.1 copies a printable `\` as is, so try the raw form first.
    let raw = r.len() == s.len() && r.iter().zip(s).all(|(&a, &b)| a == b || (a == b'_' && !(0x20..0x7f).contains(&b)));
    raw || (r.contains(&b'\\') && unescape_ssid(reported) == ssid)
}

/// Seconds a join may take: a network that never showed up gives up
/// sooner than one that was found (authentication may retry).
fn join_deadline_s(found: bool) -> u64 {
    if found { 25 } else { 12 }
}

/// `wpa_supplicant` writes SSIDs with printf-style escapes.
fn unescape_ssid(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            match b[i + 1] {
                b'x' if i + 3 < b.len() => {
                    if let Some(v) = std::str::from_utf8(&b[i + 2..i + 4]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                        out.push(v);
                        i += 4;
                        continue;
                    }
                }
                c @ (b'\\' | b'"' | b'\'') => {
                    out.push(c);
                    i += 2;
                    continue;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// `SCAN_RESULTS`: a header, then `bssid\tfreq\tsignal\tflags\tssid`.
/// wpa_supplicant 0.7.1 replaces bytes outside printable ASCII with `_`.
pub fn parse_scan_results(text: &str) -> Vec<Network> {
    let mut lines = String::new();
    for l in text.lines().skip(1) {
        let f: Vec<&str> = l.splitn(5, '\t').collect();
        if f.len() < 5 {
            continue;
        }
        let level: i32 = f[2].trim().parse().unwrap_or(-100);
        // dBm, dBm as an unsigned byte (WEXT), or a 0..100 quality.
        let dbm = if level > 110 {
            level - 256
        } else if level > 0 {
            level / 2 - 100
        } else {
            level
        };
        let secure = f[3].contains("WPA") || f[3].contains("RSN") || f[3].contains("WEP");
        let ssid = unescape_ssid(f[4]);
        lines.push_str(&format!("{dbm}\t{}\t{}\n", secure as u8, ssid.replace(['\t', '\n'], " ")));
    }
    parse_networks(&lines)
}

/// WPA-PSK key from a passphrase (PBKDF2-HMAC-SHA1, 4096 rounds), so the
/// config never has to quote a passphrase.
fn psk_hex(ssid: &str, passphrase: &str) -> String {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(passphrase.as_bytes(), ssid.as_bytes(), 4096, &mut key);
    midad_ota::hex(&key)
}

/// The private wpa_supplicant config: the control socket, and the network
/// to join when there is one (SSID in hex, the key pre-hashed: no quoting).
fn write_conf(w: Option<&WifiConfig>) -> io::Result<()> {
    let mut c = format!("ctrl_interface={CTRL_DIR}\nupdate_config=0\n");
    if let Some(w) = w {
        c.push_str("network={\n");
        c.push_str(&format!("\tssid={}\n\tscan_ssid=1\n", midad_ota::hex(w.ssid.as_bytes())));
        if w.password.is_empty() {
            c.push_str("\tkey_mgmt=NONE\n");
        } else if w.password.len() == 64 && w.password.bytes().all(|b| b.is_ascii_hexdigit()) {
            c.push_str(&format!("\tkey_mgmt=WPA-PSK\n\tpsk={}\n", w.password.to_ascii_lowercase()));
        } else {
            c.push_str(&format!("\tkey_mgmt=WPA-PSK\n\tpsk={}\n", psk_hex(&w.ssid, &w.password)));
        }
        c.push_str("}\n");
    }
    fs::write(CONF, c)
}

/// Nickel switches the i.MX50's DVFS core on while Wi-Fi runs (and
/// KOReader copies it) on kernels without an `ondemand` governor.
fn dvfs(on: bool) {
    let knob = Path::new("/sys/devices/platform/mxc_dvfs_core.0/enable");
    let governors = fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/scaling_available_governors").unwrap_or_default();
    if !knob.exists() || governors.contains("ondemand") || governors.contains("interactive") {
        return;
    }
    if on {
        let _ = fs::write("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor", "userspace\n");
        let _ = fs::write(knob, "1\n");
    } else {
        let _ = fs::write(knob, "0\n");
    }
}

pub struct Wifi {
    iface: String,
    module: String,
    platform: String,
    /// `up` has started loading things (so `down` has work to do).
    up: bool,
    /// `up` finished: driver loaded, wpa_supplicant answering.
    ready: bool,
    /// The network the interface is associated with and has an address on.
    joined: Option<String>,
}

/// Why a request stopped when `cancel` said so.
pub const CANCELLED: &str = "Cancelled.";

impl Wifi {
    pub fn from_env() -> Wifi {
        let get = |k: &str, d: &str| std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_string());
        Wifi { iface: get("INTERFACE", "eth0"), module: get("WIFI_MODULE", "dhd"), platform: get("PLATFORM", "mx50-ntx"), up: false, ready: false, joined: None }
    }

    /// Is any part of the Wi-Fi driver loaded (by us, or left behind by a
    /// reader that exited in the middle of a request)? The device must
    /// not suspend while it is.
    pub fn loaded(&self) -> bool {
        module_loaded("sdio_wifi_pwr") || module_loaded(&self.module)
    }

    pub fn describe(&self) -> String {
        format!("wifi: interface {}, module {}, drivers /drivers/{}/wifi", self.iface, self.module, self.platform)
    }

    fn driver(&self, name: &str) -> String {
        format!("/drivers/{}/wifi/{}.ko", self.platform, name)
    }

    /// Load the driver and start wpa_supplicant (no network yet). `cancel`
    /// is asked between the steps (the daily upkeep stops when the reader
    /// is woken): true ends it with "Cancelled.", and `down` undoes it.
    pub fn up(&mut self, log: &Log, cancel: &mut dyn FnMut() -> bool) -> Result<(), String> {
        if self.ready {
            return Ok(());
        }
        log.line(&self.describe());
        // Before the first insmod: if any step fails, `down` still undoes
        // the ones that worked.
        self.up = true;
        dvfs(true);
        if !module_loaded("sdio_wifi_pwr") {
            run(log, "insmod", &[&self.driver("sdio_wifi_pwr")], Duration::from_secs(10)).map_err(|e| format!("Wi-Fi power driver: {e}"))?;
            std::thread::sleep(Duration::from_millis(250));
        }
        if cancel() {
            return Err(CANCELLED.into());
        }
        if !module_loaded(&self.module) {
            let path = std::env::var("WIFI_MODULE_PATH").ok().filter(|p| Path::new(p).exists()).unwrap_or_else(|| self.driver(&self.module));
            run(log, "insmod", &[&path], Duration::from_secs(15)).map_err(|e| format!("Wi-Fi driver: {e}"))?;
            // The driver brings the interface up asynchronously.
            std::thread::sleep(Duration::from_secs(1));
        }
        // Powering the chip up enumerates it on SDIO in the background;
        // the interface appears when the driver has probed it.
        let dev = PathBuf::from(format!("/sys/class/net/{}", self.iface));
        let start = Instant::now();
        while !dev.exists() && start.elapsed() < Duration::from_secs(8) {
            if cancel() {
                return Err(CANCELLED.into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if !dev.exists() {
            return Err(format!("The Wi-Fi interface {} did not appear.", self.iface));
        }
        let _ = run(log, "ifconfig", &[&self.iface, "up"], Duration::from_secs(5));
        if self.module == "dhd" {
            let _ = run(log, "wlarm_le", &["-i", &self.iface, "up"], Duration::from_secs(5));
        }
        write_conf(None).map_err(|e| format!("wpa config: {e}"))?;
        let _ = fs::create_dir_all(CTRL_DIR);
        let _ = fs::remove_file(Path::new(CTRL_DIR).join(&self.iface));
        run(log, "wpa_supplicant", &["-D", "wext", "-s", "-i", &self.iface, "-c", CONF, "-C", CTRL_DIR, "-B"], Duration::from_secs(10)).map_err(|e| format!("wpa_supplicant: {e}"))?;
        // Wait for its control socket.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(6) && !cancel() {
            if Ctrl::open(&self.iface).and_then(|c| c.cmd("PING")).map(|r| r.starts_with("PONG")).unwrap_or(false) {
                self.ready = true;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err("wpa_supplicant did not start".into())
    }

    pub fn scan(&mut self, log: &Log) -> Result<Vec<Network>, String> {
        self.up(log, &mut || false)?;
        let ctrl = Ctrl::open(&self.iface).map_err(|e| format!("Wi-Fi control: {e}"))?;
        let mut found = Vec::new();
        for attempt in 0..3 {
            let r = ctrl.cmd("SCAN").map_err(|e| format!("scan: {e}"))?;
            if !r.starts_with("OK") && !r.contains("BUSY") {
                log.line(&format!("wifi: SCAN answered {}", r.trim()));
            }
            // A scan takes a few seconds; the first one after loading the
            // driver often comes back empty.
            std::thread::sleep(Duration::from_millis(if attempt == 0 { 3500 } else { 2500 }));
            let text = ctrl.cmd("SCAN_RESULTS").map_err(|e| format!("scan: {e}"))?;
            found = parse_scan_results(&text);
            if !found.is_empty() {
                break;
            }
        }
        log.line(&format!("wifi: {} networks", found.len()));
        Ok(found)
    }

    /// Join `w` and get an address. Errors are sentences for the user.
    /// `cancel` as for [`Wifi::up`].
    pub fn join(&mut self, log: &Log, w: &WifiConfig, cancel: &mut dyn FnMut() -> bool) -> Result<(), String> {
        if self.joined.as_deref() == Some(w.ssid.as_str()) {
            // A previous request may have succeeded before the router went
            // away. Verify the link before starting HTTP or time requests.
            if let Ok(status) = Ctrl::open(&self.iface).and_then(|c| c.status()) {
                if has_connection(&status, &w.ssid) {
                    return Ok(());
                }
            }
            self.joined = None;
        }
        self.up(log, cancel)?;
        write_conf(Some(w)).map_err(|e| format!("wpa config: {e}"))?;
        let ctrl = Ctrl::open(&self.iface).map_err(|e| format!("Wi-Fi control: {e}"))?;
        ctrl.cmd("RECONFIGURE").map_err(|e| format!("Wi-Fi control: {e}"))?;
        let start = Instant::now();
        let mut last = String::new();
        // Seen the network (associating or past it): this attempt keeps the
        // long deadline even if the supplicant falls back to a search.
        let mut found = false;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            if cancel() {
                return Err(CANCELLED.into());
            }
            let st = ctrl.status().unwrap_or_default();
            let state = st.lines().find_map(|l| l.strip_prefix("wpa_state=")).unwrap_or("").to_string();
            if state != last {
                log.line(&format!("wifi: {state}"));
                last = state.clone();
            }
            if state == "COMPLETED" {
                break;
            }
            // Leave time for authentication, but stop the search for a
            // network that never showed sooner than that longer deadline.
            let searching = matches!(state.as_str(), "SCANNING" | "DISCONNECTED" | "INACTIVE" | "");
            found |= !searching;
            if start.elapsed() > Duration::from_secs(join_deadline_s(found)) {
                return Err(match state.as_str() {
                    "4WAY_HANDSHAKE" | "GROUP_HANDSHAKE" => format!("{} did not accept the password.", w.ssid),
                    "SCANNING" | "DISCONNECTED" | "INACTIVE" => format!("{} is not in reach (or did not accept the password).", w.ssid),
                    s => format!("Could not join {} ({s}).", w.ssid),
                });
            }
        }
        // An address. busybox udhcpc: -n exit without a lease, -q quit
        // once it has one; Kobo's script (not busybox's default path) sets
        // the route and resolv.conf. dhcpcd, what nickel uses, if that fails.
        let script = ["/etc/udhcpc.d/default.script", "/usr/share/udhcpc/default.script"].into_iter().find(|p| Path::new(p).exists());
        if cancel() {
            return Err(CANCELLED.into());
        }
        let mut args = vec!["-i", self.iface.as_str(), "-n", "-q", "-t", "5", "-T", "3"];
        if let Some(s) = script {
            args.extend(["-s", s]);
        }
        if run(log, "udhcpc", &args, Duration::from_secs(19)).is_err() {
            run(log, "dhcpcd", &["-d", "-t", "15", "-w", &self.iface], Duration::from_secs(19)).map_err(|_| format!("{} gave no network address (DHCP).", w.ssid))?;
        }
        // A lease without DNS servers would make every name fail.
        let resolv = fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
        if !resolv.lines().any(|l| l.trim_start().starts_with("nameserver")) {
            log.line("wifi: no nameserver from DHCP, using 1.1.1.1");
            let _ = fs::write("/etc/resolv.conf", "nameserver 1.1.1.1\nnameserver 8.8.8.8\n");
        }
        // Still on the network after DHCP, with a real address when the
        // supplicant reports one (older ones may leave it out).
        let status = ctrl.status().map_err(|_| format!("{} has no usable connection.", w.ssid))?;
        if !joined_after_dhcp(&status, &w.ssid) {
            return Err(format!("{} has no usable connection.", w.ssid));
        }
        let ip = status.lines().find_map(|l| l.strip_prefix("ip_address="));
        log.line(&format!("wifi: joined {}, address {}", w.ssid, ip.unwrap_or("?")));
        self.joined = Some(w.ssid.clone());
        Ok(())
    }

    /// Stop everything `up` started and unload the driver. Keyed on what
    /// is loaded rather than on `up` alone, so it also clears what a
    /// previous reader left (called at start for that).
    pub fn down(&mut self, log: &Log) {
        let socket = Path::new(CTRL_DIR).join(&self.iface);
        if !self.up && !self.loaded() && !socket.exists() {
            return;
        }
        if !self.up {
            log.line("wifi: driver loaded (left by a previous run, or would not unload): switching it off");
        }
        if let Ok(c) = Ctrl::open(&self.iface) {
            let _ = c.cmd("TERMINATE");
        }
        let _ = run(log, "dhcpcd", &["-d", "-k", &self.iface], Duration::from_secs(5));
        let _ = run(log, "killall", &["udhcpc", "dhcpcd", "wpa_supplicant"], Duration::from_secs(5));
        if self.module == "dhd" {
            let _ = run(log, "wlarm_le", &["-i", &self.iface, "down"], Duration::from_secs(5));
        }
        let _ = run(log, "ifconfig", &[&self.iface, "down"], Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(200));
        if module_loaded(&self.module) {
            let _ = run(log, "rmmod", &[&self.module], Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(200));
        }
        if module_loaded("sdio_wifi_pwr") {
            let _ = run(log, "rmmod", &["sdio_wifi_pwr"], Duration::from_secs(10));
        }
        let _ = fs::remove_file(CONF);
        let _ = fs::remove_file(&socket);
        dvfs(false);
        self.up = false;
        self.ready = false;
        self.joined = None;
        if self.loaded() {
            log.line("wifi: off, but the driver would not unload");
        } else {
            log.line("wifi: off");
        }
    }
}

/// Set the system clock and write it to the RTC (UTC), so it survives
/// sleep and reboots. False when the time did not reach the RTC: the
/// system clock is read back from it after every resume, so the time
/// would not hold.
pub fn set_clock(log: &Log, unix_ms: i64) -> bool {
    let tv = libc::timeval { tv_sec: (unix_ms / 1000) as _, tv_usec: ((unix_ms % 1000) * 1000) as _ };
    let ok = unsafe { libc::settimeofday(&tv, core::ptr::null()) } == 0;
    if !ok {
        log.line(&format!("settimeofday failed: {}", io::Error::last_os_error()));
        return false;
    }
    // The RTC must agree: the minute alarm counts against its clock.
    let rtc = crate::sys::rtc_set(unix_ms / 1000) || run(log, "hwclock", &["-w", "-u"], Duration::from_secs(10)).is_ok();
    if !rtc {
        log.line("could not write the RTC: it keeps its old time");
    }
    rtc
}

/// The current time if the clock looks set (not the RTC's 2011 default).
pub fn now() -> Option<i64> {
    now_ms().map(|ms| ms / 1000)
}

/// The same in milliseconds.
pub fn now_ms() -> Option<i64> {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
    (ms >= (midad_ota::TIME_FLOOR - 86_400) * 1000).then_some(ms)
}

/// The update check's verdict for this device and pack.
pub fn check_update(client: &midad_net::Client, pack_version: u16, log: &Log) -> Result<(UpdateInfo, Option<midad_ota::Manifest>), String> {
    let _phase = watchdog::enter(Phase::Net, 0);
    let m = midad_net::latest(client, midad_ota::DEVICE_KOBO, midad_ota::CHANNEL_STABLE, midad_ota::BUILD, &[]).map_err(|e| format!("{e}"))?;
    log.line(&format!("update: server has build {} ({}), this is {}", m.build, m.version, midad_ota::BUILD));
    Ok(match midad_ota::verdict(&m, midad_ota::DEVICE_KOBO, midad_ota::CHANNEL_STABLE, midad_ota::BUILD, pack_version) {
        midad_ota::Verdict::Newer => (UpdateInfo::Available { build: m.build, version: m.version.clone(), size: m.size, notes: m.notes.clone() }, Some(m)),
        midad_ota::Verdict::NeedsPack { min, max } => (UpdateInfo::NeedsPack { version: m.version.clone(), min, max }, None),
        midad_ota::Verdict::UpToDate => (UpdateInfo::UpToDate, None),
        midad_ota::Verdict::Mismatch => return Err("The server sent a release for another device.".into()),
    })
}

/// Download `m` (a signed KoboRoot.tgz) into `.kobo/` for rcS to install
/// at the next boot. `progress(done, total)` is called as it arrives.
pub fn stage_update(client: &midad_net::Client, m: &midad_ota::Manifest, log: &Log, mut progress: impl FnMut(u64, u64)) -> Result<(), String> {
    let part = PathBuf::from(format!("{UPDATE_TARBALL}.part"));
    let mut f = fs::File::create(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    let mut last = Instant::now();
    let r = midad_net::download(
        client,
        m,
        |chunk| {
            // A fresh watchdog step per chunk: a stalled transfer still
            // trips it, a slow steady one does not.
            let _phase = watchdog::enter(Phase::Net, 0);
            io::Write::write_all(&mut f, chunk)
        },
        |done, total| {
            if last.elapsed() > Duration::from_millis(1500) {
                last = Instant::now();
                progress(done, total);
            }
            true
        },
    );
    if let Err(e) = r {
        let _ = fs::remove_file(&part);
        return Err(format!("{e}"));
    }
    let _ = f.sync_all();
    drop(f);
    // rcS checks the archive with `gunzip -t` too; refuse anything that is
    // not even gzip before it gets that far.
    // Three bytes at most are read (gzip magic, and more than a header).
    let head = fs::File::open(&part)
        .and_then(|mut f| {
            let mut b = [0u8; 3];
            io::Read::read_exact(&mut f, &mut b).map(|_| b)
        })
        .map(|b| b[0] == 0x1f && b[1] == 0x8b)
        .unwrap_or(false);
    if !head {
        let _ = fs::remove_file(&part);
        return Err("The update is not a gzip archive.".into());
    }
    fs::rename(&part, UPDATE_TARBALL).map_err(|e| format!("{UPDATE_TARBALL}: {e}"))?;
    unsafe { libc::sync() };
    log.line(&format!("update: build {} staged as {UPDATE_TARBALL}", m.build));
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn join_checks_the_link_after_dhcp() {
        assert!(super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Home\nip_address=10.0.0.5\n", "Home"));
        assert!(super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Home\n", "Home"));
        assert!(!super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Home\nip_address=0.0.0.0\n", "Home"));
        assert!(!super::joined_after_dhcp("wpa_state=SCANNING\nssid=Home\nip_address=10.0.0.5\n", "Home"));
        assert!(!super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Other\n", "Home"));
        // 0.7.1 writes "Café" as "Caf__"; newer ones escape it.
        assert!(super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Caf__\n", "Café"));
        assert!(super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Caf\\xc3\\xa9\n", "Café"));
        assert!(!super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Cafe_\n", "Café"));
        assert!(!super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Caf_\n", "Café"));
        assert!(super::joined_after_dhcp("wpa_state=COMPLETED\nssid=Home\\net\n", "Home\\net"));
    }

    #[test]
    fn cached_connection_requires_a_live_link_and_address() {
        assert!(super::has_connection("wpa_state=COMPLETED\nssid=Home\nip_address=192.168.1.2\n", "Home"));
        for status in [
            "wpa_state=DISCONNECTED\nssid=Home\nip_address=192.168.1.2\n",
            "wpa_state=COMPLETED\nssid=Other\nip_address=192.168.1.2\n",
            "wpa_state=COMPLETED\nssid=Home\nip_address=0.0.0.0\n",
            "wpa_state=COMPLETED\nssid=Home\n",
        ] {
            assert!(!super::has_connection(status, "Home"));
        }
    }

    use super::*;

    #[test]
    fn scan_results() {
        let t = "bssid / frequency / signal level / flags / ssid\n\
                 00:11:22:33:44:55\t2412\t-45\t[WPA2-PSK-CCMP][ESS]\tHome\n\
                 00:11:22:33:44:56\t2437\t-70\t[ESS]\tCaf\\xc3\\xa9 Libre\n\
                 00:11:22:33:44:57\t2462\t60\t[WPA-PSK-TKIP][ESS]\tQuality \\\"quoted\\\"\n\
                 00:11:22:33:44:58\t2462\t-80\t[ESS]\t\n";
        let n = parse_scan_results(t);
        assert_eq!(n.len(), 3);
        assert_eq!((n[0].ssid.as_str(), n[0].rssi, n[0].secure), ("Home", -45, true));
        // Equal signal: by name.
        assert_eq!((n[1].ssid.as_str(), n[1].rssi, n[1].secure), ("Café Libre", -70, false));
        assert_eq!((n[2].ssid.as_str(), n[2].rssi, n[2].secure), ("Quality \"quoted\"", -70, true));
    }

    #[test]
    fn wpa_psk_test_vector() {
        // IEEE 802.11i Annex H.4: passphrase "password", SSID "IEEE".
        assert_eq!(psk_hex("IEEE", "password"), "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e");
    }
}
