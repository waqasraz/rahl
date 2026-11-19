//! Platform glue: log file, `key=value` config, suspend/resume, Kobo's
//! hardware-status FIFO (USB plug events from udev), power-supply sysfs
//! queries and a startup diagnostics dump.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quran_core::time::Tz;

use crate::watchdog::{self, Phase};

/// Append-only log on the user partition. Writes can be paused while that
/// partition is exported over USB (the host owns it then), and `sync_if_dirty`
/// flushes the kernel's buffers so a hard reset loses as little as possible:
/// a half-written FAT is what sends the stock boot script to its
/// factory-reset screen.
///
/// Past its cap (1 MB; 4 MB with the developer log) the file moves to
/// `midad.1.log`, replacing the one before, so the last cap's worth of
/// history is always there.
///
/// The developer log (`devlog=1` in midad.cfg, for test devices) stamps
/// every line with the local wall-clock time, and the reader logs more
/// through [`Log::dev_line`]: input-to-panel latencies, vitals once a
/// minute, what a sleep cost the battery, how long each network step
/// took. See docs/kobo.md.
pub struct Log {
    path: PathBuf,
    t0: Instant,
    enabled: Cell<bool>,
    paused: Cell<bool>,
    dirty: Cell<bool>,
    stamper: Stamper,
    /// Lines since the size was last checked.
    lines: Cell<u32>,
}

impl Log {
    pub fn new(path: &Path, enabled: bool, dev: bool) -> Self {
        let log = Log {
            path: path.to_path_buf(),
            t0: Instant::now(),
            enabled: Cell::new(enabled),
            paused: Cell::new(false),
            dirty: Cell::new(false),
            stamper: Stamper { dev, tz: Arc::new(Mutex::new(Tz::UTC)) },
            lines: Cell::new(0),
        };
        if enabled {
            if let Ok(m) = fs::metadata(path) {
                if m.len() > log.cap() {
                    log.rotate();
                }
            }
        }
        log
    }

    pub fn dev(&self) -> bool {
        self.stamper.dev
    }

    /// Whether the log goes to the card at all (`log=1`).
    pub fn enabled(&self) -> bool {
        self.enabled.get()
    }

    /// The local time zone for the stamps (the app's).
    pub fn set_tz(&self, tz: Tz) {
        if let Ok(mut z) = self.stamper.tz.lock() {
            *z = tz;
        }
    }

    fn cap(&self) -> u64 {
        if self.stamper.dev {
            4 << 20
        } else {
            1 << 20
        }
    }

    /// `midad.log` → `midad.1.log` (the one before it goes). A rename that
    /// fails leaves both files as they were.
    fn rotate(&self) {
        let _ = fs::rename(&self.path, self.path.with_extension("1.log"));
    }

    fn stamp(&self) -> String {
        self.stamper.stamp()
    }

    pub fn line(&self, msg: &str) {
        let t = self.t0.elapsed().as_secs_f64();
        let stamp = self.stamp();
        eprintln!("{stamp}[{t:9.3}] {msg}");
        if self.enabled.get() && !self.paused.get() {
            let _phase = watchdog::enter(Phase::Log, 0);
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
                let _ = writeln!(f, "{stamp}[{t:9.3}] {msg}");
                self.dirty.set(true);
                let n = self.lines.get() + 1;
                self.lines.set(n);
                if n % 64 == 0 && f.metadata().map(|m| m.len() > self.cap()).unwrap_or(false) {
                    drop(f);
                    self.rotate();
                }
            }
        }
    }

    /// A line for the developer log only (not even formatted otherwise).
    pub fn dev_line(&self, f: impl FnOnce() -> String) {
        if self.stamper.dev {
            self.line(&f());
        }
    }

    /// Stop touching the partition (USB export).
    pub fn pause(&self) {
        self.paused.set(true);
    }

    pub fn resume(&self) {
        self.paused.set(false);
    }

    /// Something else wrote to the partition (state file).
    pub fn mark_dirty(&self) {
        self.dirty.set(true);
    }

    /// Flush filesystem buffers if anything was written since the last flush.
    pub fn sync_if_dirty(&self) {
        if self.dirty.replace(false) {
            let _phase = watchdog::enter(Phase::Sync, 0);
            unsafe { libc::sync() };
        }
    }

    /// Where the file is and when this process started: for a line written
    /// by another thread (the watchdog) in the same format.
    pub fn path_and_start(&self) -> (PathBuf, Instant, Stamper) {
        (self.path.clone(), self.t0, self.stamper.clone())
    }
}

/// The developer log's wall-clock stamp, shareable with other threads
/// (the watchdog's lines carry it too). The zone follows [`Log::set_tz`].
#[derive(Clone)]
pub struct Stamper {
    dev: bool,
    tz: Arc<Mutex<Tz>>,
}

impl Stamper {
    /// "MM-DD HH:MM:SS.mmm " in local time (developer log, clock set).
    pub fn stamp(&self) -> String {
        if !self.dev {
            return String::new();
        }
        let Ok(d) = SystemTime::now().duration_since(UNIX_EPOCH) else { return String::new() };
        let secs = d.as_secs() as i64;
        if secs < midad_ota::TIME_FLOOR - 86_400 {
            return String::new();
        }
        let Ok(tz) = self.tz.lock().map(|z| *z) else { return String::new() };
        let l = tz.local(secs);
        format!("{:02}-{:02} {:02}:{:02}:{:02}.{:03} ", l.date.month, l.date.day, l.hour, l.minute, l.second, d.subsec_millis())
    }
}

/// One line in the log's format from any thread: to stderr, and to the
/// card when `path` is given (`log=1`). Used by the watchdog, which must not
/// touch the main thread's phase. Write errors are ignored (no panic).
pub fn append_line(path: Option<&Path>, t0: Instant, stamper: &Stamper, msg: &str) {
    let t = t0.elapsed().as_secs_f64();
    let stamp = stamper.stamp();
    let _ = writeln!(io::stderr(), "{stamp}[{t:9.3}] {msg}");
    if let Some(Ok(mut f)) = path.map(|p| OpenOptions::new().create(true).append(true).open(p)) {
        let _ = writeln!(f, "{stamp}[{t:9.3}] {msg}");
    }
}

pub struct Config(HashMap<String, String>);

impl Config {
    pub fn load(path: &Path) -> Self {
        let mut m = HashMap::new();
        if let Ok(text) = fs::read_to_string(path) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    m.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
        }
        Config(m)
    }

    pub fn get(&self, key: &str, default: &str) -> String {
        self.0.get(key).cloned().unwrap_or_else(|| default.to_string())
    }

    pub fn get_u32(&self, key: &str, default: u32) -> u32 {
        self.0.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }

    pub fn get_f32(&self, key: &str, default: f32) -> f32 {
        self.0.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
}

/// Step 1 of suspend: tell the NTX kernel a user-initiated sleep is coming
/// (1 = keep the panel contents, power down USB/touch). The kernel starts
/// shutting things down asynchronously; the stock software waits about 2 s
/// before step 2, and a too early "mem" fails with EBUSY.
pub fn suspend_prepare(log: &Log) {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    if let Err(e) = fs::write("/sys/power/state-extended", "1\n") {
        log.line(&format!("state-extended unavailable: {e}"));
    }
}

/// Step 2: enter suspend. Returns after wake-up, or with the error when the
/// kernel refused every attempt.
pub fn suspend_enter(log: &Log) -> io::Result<()> {
    let _phase = watchdog::enter(Phase::Suspend, 0);
    unsafe { libc::sync() };
    let mut result = Err(io::Error::other("suspend not attempted"));
    for attempt in 1..=3 {
        match write_mem() {
            Ok(()) => {
                result = Ok(());
                break;
            }
            Err(e) => {
                log.line(&format!("suspend attempt {attempt} failed: {e}"));
                result = Err(e);
                std::thread::sleep(Duration::from_millis(700));
            }
        }
    }
    result
}

/// Step 3 (after wake-up or an abandoned sleep): back to normal mode and
/// re-arm the infrared touch panel where the kernel has the knob (zForce /
/// Neonode panels stay asleep after resume otherwise; same as KOReader).
pub fn suspend_finish() {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let _ = fs::write("/sys/power/state-extended", "0\n");
    std::thread::sleep(Duration::from_millis(100));
    // The Glo HD's zForce sits on i2c bus 1 (bus 0 on boards before rev A10).
    for p in [
        "/sys/devices/virtual/input/input1/neocmd",
        "/sys/devices/platform/imx-i2c.0/i2c-0/0-0050/neocmd",
        "/sys/devices/platform/imx-i2c.1/i2c-1/1-0050/neocmd",
        "/sys/devices/platform/ntx_touch/neocmd",
    ] {
        if Path::new(p).exists() {
            let _ = fs::write(p, "a\n");
        }
    }
}

/// The Kobo this is, as far as the reader needs to know: the Mini it was
/// written for, the Glo HD, or another one (treated by its screen size).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// N705 "pixie": 600×800, no front light, a slide switch.
    Mini,
    /// N437 "alyssum": 1072×1448 at 300 ppi, a front light (no warmth),
    /// a power button and a sleep-cover sensor.
    GloHd,
    /// Anything else, with its product id when known.
    Other(u16),
}

impl Model {
    /// From the boot script's `PRODUCT` (rcS exports it), else the device
    /// id ending `.kobo/version`, else the panel: a 1448×1072 panel is a
    /// Glo HD, an 800×600 one a Mini.
    pub fn detect(fb_w: usize, fb_h: usize) -> Model {
        match std::env::var("PRODUCT").as_deref() {
            Ok("pixie") => return Model::Mini,
            Ok("alyssum") => return Model::GloHd,
            _ => {}
        }
        let id = fs::read_to_string("/mnt/onboard/.kobo/version").ok().and_then(|v| Self::id_from_version(&v));
        match id {
            Some(340) => Model::Mini,
            Some(371) => Model::GloHd,
            Some(n) => Model::Other(n),
            None => match (fb_w.min(fb_h), fb_w.max(fb_h)) {
                (1072, 1448) => Model::GloHd,
                (600, 800) => Model::Mini,
                _ => Model::Other(0),
            },
        }
    }

    /// The device id: the last field of `.kobo/version`
    /// ("…,00000000-0000-0000-0000-000000000371").
    fn id_from_version(v: &str) -> Option<u16> {
        let last = v.trim().rsplit(',').next()?;
        let digits = last.get(last.len().checked_sub(3)?..)?;
        digits.parse().ok()
    }

    /// The USB product id the stock export script announces the device by.
    pub fn usb_product(self) -> &'static str {
        match self {
            Model::GloHd => "0x4223",
            _ => "0x4183",
        }
    }

    /// How long after a panel update the kernel refuses to suspend, in
    /// ms: the Glo HD's e-ink PMIC waits 800 ticks (8 s at HZ=100) for VEE
    /// to settle after the panel powers down; a little over that.
    pub fn suspend_settle_ms(self) -> u32 {
        match self {
            Model::GloHd => 8_500,
            _ => 0,
        }
    }

    /// A front light the reader can set (through `/dev/ntx_io`).
    pub fn frontlight(self) -> bool {
        self == Model::GloHd && Path::new(NTX_IO).exists()
    }
}

const NTX_IO: &str = "/dev/ntx_io";
/// `CM_FRONT_LIGHT_SET` on `/dev/ntx_io`: the level, 0-100, passed by value.
const CM_FRONT_LIGHT_SET: libc::c_ulong = 241;

/// Set the front light to `level` percent (0 = off). The kernel keeps no
/// level to read back and does not restore it after suspend: the reader
/// remembers what it set and sets it again on waking.
pub fn set_frontlight(level: u8) -> io::Result<()> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(NTX_IO)?;
    let r = unsafe { libc::ioctl(f.as_raw_fd(), CM_FRONT_LIGHT_SET as _, level.min(100) as libc::c_ulong) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// The RTC (`pmic_rtc`: an MSP430 microcontroller behind the mc13892 driver
// on the Mini). Facts from Kobo's 2.6.35 sources and KOReader's notes:
// /dev/rtc0 opens one at a time (rcS's hwclock and pickel hold it briefly
// at boot: retry on EBUSY); there is no sysfs `wakealarm`; the alarm is a
// 16-bit countdown the driver computes against the RTC's own clock, so a
// target is taken from the RTC's time, never more than 65535 s ahead and
// never at or before "now" (that sleeps until the power switch); and only
// RTC_AIE_OFF disarms it (`enabled = 0` is ignored).
const RTC_DEV: &str = "/dev/rtc0";
const RTC_RD_TIME: u32 = 0x8024_7009;
const RTC_SET_TIME: u32 = 0x4024_700a;
const RTC_WKALM_SET: u32 = 0x4028_700f;
const RTC_AIE_OFF: u32 = 0x7002;
/// NTX's `_IOR('p', 0x13, unsigned long)`: 1 when the alarm fired (and
/// clears the latch).
const RTC_WAKEUP_FLAG: u32 = 0x8004_7013;

#[repr(C)]
#[derive(Default)]
struct RtcTime {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
}

#[repr(C)]
struct RtcWkalrm {
    enabled: u8,
    pending: u8,
    time: RtcTime,
}

fn rtc_open() -> Option<File> {
    for _ in 0..10 {
        match OpenOptions::new().read(true).open(RTC_DEV) {
            Ok(f) => return Some(f),
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => return None,
        }
    }
    None
}

fn tm_of(t: i64) -> Option<RtcTime> {
    let mut tm: libc::tm = unsafe { core::mem::zeroed() };
    let tt = t as _;
    if unsafe { libc::gmtime_r(&tt, &mut tm) }.is_null() {
        return None;
    }
    Some(RtcTime { sec: tm.tm_sec, min: tm.tm_min, hour: tm.tm_hour, mday: tm.tm_mday, mon: tm.tm_mon, year: tm.tm_year, wday: tm.tm_wday, yday: tm.tm_yday, isdst: 0 })
}

/// Days from 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The RTC's time (UTC), or None when it cannot be read.
pub fn rtc_read() -> Option<i64> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let f = rtc_open()?;
    let mut t = RtcTime::default();
    if unsafe { libc::ioctl(f.as_raw_fd(), RTC_RD_TIME as _, &mut t) } != 0 {
        return None;
    }
    let days = days_from_civil(t.year as i64 + 1900, t.mon as i64 + 1, t.mday as i64);
    Some(days * 86_400 + t.hour as i64 * 3600 + t.min as i64 * 60 + t.sec as i64)
}

/// Write the RTC (UTC). False when it cannot be written.
pub fn rtc_set(t: i64) -> bool {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let (Some(f), Some(tm)) = (rtc_open(), tm_of(t)) else { return false };
    unsafe { libc::ioctl(f.as_raw_fd(), RTC_SET_TIME as _, &tm) == 0 }
}

/// Set the system clock from the RTC: after a resume the kernel's own
/// restore leaves up to a second of error each time, which a minute clock
/// woken 1440 times a day would accumulate.
pub fn clock_from_rtc() -> Option<i64> {
    let t = rtc_read()?;
    let tv = libc::timeval { tv_sec: t as _, tv_usec: 0 };
    unsafe { libc::settimeofday(&tv, core::ptr::null()) };
    Some(t)
}

/// How far ahead the minute alarm must be when it is armed: `sync()` and
/// up to three "mem" attempts 700 ms apart come before the kernel sleeps,
/// and an alarm that expires before then is lost (the device would sleep
/// until the switch with the clock stopped).
pub const ALARM_LEAD_S: i64 = 10;

/// Seconds to the RTC's next minute boundary.
pub fn rtc_to_next_minute() -> Option<i64> {
    rtc_read().map(|now| (now / 60 + 1) * 60 - now)
}

/// Arm the RTC to wake the device at the next minute boundary of the
/// RTC's clock (the one after, when that is under `ALARM_LEAD_S` away).
/// Returns the target (RTC time).
pub fn rtc_wake_next_minute() -> Result<i64, String> {
    let now = rtc_read().ok_or("rtc alarm: cannot read the RTC")?;
    let mut target = (now / 60 + 1) * 60;
    if target - now < ALARM_LEAD_S {
        target += 60;
    }
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let f = rtc_open().ok_or("rtc alarm: cannot open the RTC")?;
    let mut a = RtcWkalrm { enabled: 1, pending: 0, time: tm_of(target).ok_or("rtc alarm: bad time")? };
    if unsafe { libc::ioctl(f.as_raw_fd(), RTC_WKALM_SET as _, &mut a) } != 0 {
        return Err(format!("rtc alarm: {}", io::Error::last_os_error()));
    }
    Ok(target)
}

/// Disarm the wake-up alarm (and leave none behind to power the device on).
pub fn rtc_wake_clear() {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    if let Some(f) = rtc_open() {
        unsafe { libc::ioctl(f.as_raw_fd(), RTC_AIE_OFF as _, 0) };
    }
}

/// True when the last wake was the RTC alarm (NTX's latch; reading clears
/// it). None when the kernel lacks the call.
pub fn rtc_woke_us() -> Option<bool> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let f = rtc_open()?;
    let mut flag: libc::c_ulong = 0;
    if unsafe { libc::ioctl(f.as_raw_fd(), RTC_WAKEUP_FLAG as _, &mut flag) } != 0 {
        return None;
    }
    Some(flag != 0)
}

/// Last lines of the kernel log (what woke the device up is printed there
/// on these kernels).
pub fn dmesg_tail(n: usize) -> Vec<String> {
    let _phase = watchdog::enter(Phase::Exec, 0);
    let out = match std::process::Command::new("dmesg").output() {
        Ok(o) => o.stdout,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&out);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].iter().map(|l| l.to_string()).collect()
}

/// Write "mem" to /sys/power/state from a helper thread that has used the
/// FPU first. This 2.6.35 kernel does not save the live VFP state before
/// suspending (fixed upstream in 3.0), so the thread that triggers suspend
/// comes back with garbage FPU registers and control word. Making another
/// thread take over the FPU first forces the kernel to save the main
/// thread's state to memory; the main thread gets it back on its next FPU
/// use, and only the helper (which does no more arithmetic) is affected.
fn write_mem() -> io::Result<()> {
    std::thread::spawn(|| {
        let a = std::hint::black_box(1.5f64);
        let b = std::hint::black_box(2.25f64);
        let _ = std::hint::black_box(a * b + 0.5);
        fs::write("/sys/power/state", "mem\n")
    })
    .join()
    .unwrap_or_else(|_| Err(io::Error::other("suspend thread panicked")))
}

/// Kobo's udev scripts write lines such as "usb plug add" / "usb plug remove"
/// into this FIFO for the reader application. Opened read+write so a writer
/// never blocks and we never see EOF.
pub struct StatusFifo {
    file: File,
    partial: Vec<u8>,
}

impl StatusFifo {
    pub fn open(path: &str) -> io::Result<Self> {
        let _phase = watchdog::enter(Phase::Open, 0);
        if !Path::new(path).exists() {
            let c = CString::new(path).map_err(|_| io::Error::other("bad fifo path"))?;
            if unsafe { libc::mkfifo(c.as_ptr(), 0o666) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let file = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(path)?;
        Ok(StatusFifo { file, partial: Vec::new() })
    }

    pub fn fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    pub fn read_lines(&mut self, out: &mut Vec<String>) {
        let mut buf = [0u8; 256];
        loop {
            match self.file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => self.partial.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        while let Some(pos) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=pos).collect();
            let s = String::from_utf8_lossy(&line[..line.len() - 1]).trim().to_string();
            if !s.is_empty() {
                out.push(s);
            }
        }
    }
}

fn read_trimmed(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// Is external power present (PC or charger)? Looks at every power supply:
/// `online = 1`, or a battery `status` of Charging/Full. `None` when the
/// kernel exposes none of these.
pub fn usb_powered() -> Option<bool> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let dir = fs::read_dir("/sys/class/power_supply").ok()?;
    let mut seen = false;
    let mut powered = false;
    for e in dir.flatten() {
        if let Some(v) = read_trimmed(&e.path().join("online")) {
            seen = true;
            // The mc13892 charger reports 3 on a USB connection, not 1.
            powered |= v != "0";
        }
        if let Some(v) = read_trimmed(&e.path().join("status")) {
            seen = true;
            powered |= v.starts_with("Charging") || v.starts_with("Full");
        }
    }
    seen.then_some(powered)
}

/// Battery voltage in millivolts, from the first power supply that reports one.
pub fn battery_millivolts() -> Option<u32> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let dir = fs::read_dir("/sys/class/power_supply").ok()?;
    for e in dir.flatten() {
        if let Some(v) = read_trimmed(&e.path().join("voltage_now")).and_then(|v| v.parse::<u64>().ok()) {
            // Microvolts on this kernel; a driver reporting millivolts stays below 10 000.
            return Some(if v > 10_000 { (v / 1000) as u32 } else { v as u32 });
        }
    }
    None
}

/// One line of memory, load and battery for the developer log.
pub fn vitals(when: &str) -> String {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let rss_kib = fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1).and_then(|p| p.parse::<u64>().ok()))
        .map(|pages| pages * 4)
        .unwrap_or(0);
    let mem_free_kib = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemAvailable:") || l.starts_with("MemFree:"))
                .and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()))
        })
        .unwrap_or(0);
    let load = fs::read_to_string("/proc/loadavg").ok().and_then(|s| s.split_whitespace().next().map(String::from)).unwrap_or_default();
    let up = fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split(['.', ' ']).next().map(String::from)).unwrap_or_default();
    format!(
        "vitals ({when}): rss {rss_kib} KiB, free {mem_free_kib} KiB, load {load}, battery {}% {} mV, powered {}, up {up} s",
        battery_percent().map(|p| p.to_string()).unwrap_or_else(|| "?".into()),
        battery_millivolts().map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        match usb_powered() {
            Some(true) => "yes",
            Some(false) => "no",
            None => "?",
        }
    )
}

/// Battery charge in percent, from the first power supply that reports one.
pub fn battery_percent() -> Option<u8> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let dir = fs::read_dir("/sys/class/power_supply").ok()?;
    for e in dir.flatten() {
        if let Some(v) = read_trimmed(&e.path().join("capacity")).and_then(|v| v.parse::<u32>().ok()) {
            return Some(v.min(100) as u8);
        }
    }
    None
}

/// Interrupt counts from `/proc/interrupts`: (irq and label, total). Taken
/// before and after a suspend, the difference names the line that woke
/// the device, which this kernel does not print.
pub fn interrupts() -> Vec<(String, u64)> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let Ok(text) = fs::read_to_string("/proc/interrupts") else { return Vec::new() };
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let Some((irq, rest)) = line.split_once(':') else { continue };
        let mut total = 0u64;
        let mut words = rest.split_whitespace().peekable();
        while let Some(n) = words.peek().and_then(|w| w.parse::<u64>().ok()) {
            total += n;
            words.next();
        }
        let label = words.collect::<Vec<_>>().join(" ");
        out.push((format!("{} {label}", irq.trim()), total));
    }
    out
}

/// The interrupts that fired between two snapshots, as `irq label +n`.
pub fn interrupts_diff(before: &[(String, u64)], after: &[(String, u64)]) -> String {
    let mut parts = Vec::new();
    for (label, n) in after {
        let b = before.iter().find(|(l, _)| l == label).map(|(_, n)| *n).unwrap_or(0);
        if *n > b {
            parts.push(format!("{label} +{}", n - b));
        }
    }
    if parts.is_empty() {
        "none".into()
    } else {
        parts.join(", ")
    }
}

/// `/dev/input/event*` devices with their kernel names.
pub fn input_devices() -> Vec<(String, String)> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let mut out = Vec::new();
    if let Ok(dir) = fs::read_dir("/dev/input") {
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("event") {
                continue;
            }
            let kname = read_trimmed(&PathBuf::from(format!("/sys/class/input/{name}/device/name"))).unwrap_or_default();
            out.push((format!("/dev/input/{name}"), kname));
        }
    }
    out.sort();
    out
}

/// One-off description of the hardware state for the log: kernel, power
/// supplies, input devices, mounts. Cheap, and it is what tells us why a
/// plug or a power press went unnoticed on a device we cannot shell into.
pub fn diagnostics() -> Vec<String> {
    let _phase = watchdog::enter(Phase::Sysfs, 0);
    let mut out = Vec::new();
    if let Some(v) = read_trimmed(Path::new("/proc/version")) {
        out.push(format!("kernel: {}", v.chars().take(80).collect::<String>()));
    }
    if let Ok(dir) = fs::read_dir("/sys/class/power_supply") {
        for e in dir.flatten() {
            let p = e.path();
            let mut s = format!("power_supply {}:", e.file_name().to_string_lossy());
            for attr in ["type", "status", "online", "present", "capacity", "voltage_now"] {
                if let Some(v) = read_trimmed(&p.join(attr)) {
                    s.push_str(&format!(" {attr}={v}"));
                }
            }
            out.push(s);
        }
    } else {
        out.push("power_supply: none".into());
    }
    for (path, name) in input_devices() {
        out.push(format!("input {path}: {name}"));
    }
    for f in ["/sys/power/state", "/sys/power/state-extended", "/tmp/nickel-hardware-status", "/dev/watchdog", "/proc/sysrq-trigger", RTC_DEV] {
        out.push(format!("{f}: {}", if Path::new(f).exists() { "present" } else { "missing" }));
    }
    // Where (if anywhere) this kernel exposes the touch-panel command knob.
    let found = {
        let _exec = watchdog::enter(Phase::Exec, 0);
        std::process::Command::new("find").args(["/sys/devices", "-maxdepth", "7", "-name", "neocmd"]).output()
    };
    if let Ok(o) = found {
        let found = String::from_utf8_lossy(&o.stdout).trim().replace('\n', ", ");
        out.push(format!("neocmd: {}", if found.is_empty() { "none".to_string() } else { found }));
    }
    out.push(format!("rtc: {:?} (unix seconds, UTC)", rtc_read()));
    if let Ok(m) = fs::read_to_string("/proc/mounts") {
        for l in m.lines().filter(|l| l.contains("/mnt/onboard") || l.contains("mmcblk0p3")) {
            out.push(format!("mount: {l}"));
        }
    }
    out
}

#[cfg(test)]
mod model_tests {
    use super::Model;

    /// The model id is read from the end of `.kobo/version`.
    #[test]
    fn the_device_id_ends_the_version_file() {
        let glohd = "N437000000000,3.0.35+,4.38.23852,3.0.35+,3.0.35+,00000000-0000-0000-0000-000000000371\n";
        assert_eq!(Model::id_from_version(glohd), Some(371));
        assert_eq!(Model::id_from_version("N705,2.6.35,3.19.5761,2.6.35,2.6.35,00000000-0000-0000-0000-000000000340"), Some(340));
        assert_eq!(Model::id_from_version(""), None);
        assert_eq!(Model::id_from_version("x"), None);
    }
}
