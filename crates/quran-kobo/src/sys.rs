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
use std::time::{Duration, Instant};

/// Append-only log on the user partition. Writes can be paused while that
/// partition is exported over USB (the host owns it then), and `sync_if_dirty`
/// flushes the kernel's buffers so a hard reset loses as little as possible:
/// a half-written FAT is what sends the stock boot script to its
/// factory-reset screen.
pub struct Log {
    path: PathBuf,
    t0: Instant,
    enabled: Cell<bool>,
    paused: Cell<bool>,
    dirty: Cell<bool>,
}

impl Log {
    pub fn new(path: &Path, enabled: bool) -> Self {
        if enabled {
            if let Ok(m) = fs::metadata(path) {
                if m.len() > 1 << 20 {
                    let _ = fs::remove_file(path);
                }
            }
        }
        Log { path: path.to_path_buf(), t0: Instant::now(), enabled: Cell::new(enabled), paused: Cell::new(false), dirty: Cell::new(false) }
    }

    pub fn line(&self, msg: &str) {
        let t = self.t0.elapsed().as_secs_f64();
        eprintln!("[{t:9.3}] {msg}");
        if self.enabled.get() && !self.paused.get() {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
                let _ = writeln!(f, "[{t:9.3}] {msg}");
                self.dirty.set(true);
            }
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
            unsafe { libc::sync() };
        }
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

/// Suspend to RAM the way the stock software does on these kernels. Returns
/// after wake-up, or with the error when the kernel refused every attempt.
pub fn suspend(log: &Log) -> io::Result<()> {
    // NTX kernels: 1 = user-initiated sleep (keeps the panel contents).
    if let Err(e) = fs::write("/sys/power/state-extended", "1\n") {
        log.line(&format!("state-extended unavailable: {e}"));
    }
    // The write above starts an asynchronous shutdown of USB/touch; a too
    // early "mem" fails with EBUSY (the stock software waits ~2 s).
    std::thread::sleep(Duration::from_millis(1500));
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
    let _ = fs::write("/sys/power/state-extended", "0\n");
    // zForce / Neonode infrared panels (Touch, Mini, Glo, Aura HD) stay
    // asleep after resume unless re-armed; same workaround as KOReader.
    std::thread::sleep(Duration::from_millis(100));
    let _ = fs::write("/sys/devices/virtual/input/input1/neocmd", "a\n");
    result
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
    let dir = fs::read_dir("/sys/class/power_supply").ok()?;
    let mut seen = false;
    let mut powered = false;
    for e in dir.flatten() {
        if let Some(v) = read_trimmed(&e.path().join("online")) {
            seen = true;
            powered |= v == "1";
        }
        if let Some(v) = read_trimmed(&e.path().join("status")) {
            seen = true;
            powered |= v.starts_with("Charging") || v.starts_with("Full");
        }
    }
    seen.then_some(powered)
}

/// `/dev/input/event*` devices with their kernel names.
pub fn input_devices() -> Vec<(String, String)> {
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
    for f in ["/sys/power/state", "/sys/power/state-extended", "/sys/devices/virtual/input/input1/neocmd", "/tmp/nickel-hardware-status"] {
        out.push(format!("{f}: {}", if Path::new(f).exists() { "present" } else { "missing" }));
    }
    if let Ok(m) = fs::read_to_string("/proc/mounts") {
        for l in m.lines().filter(|l| l.contains("/mnt/onboard") || l.contains("mmcblk0p3")) {
            out.push(format!("mount: {l}"));
        }
    }
    out
}
