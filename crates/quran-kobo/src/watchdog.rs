//! Hang detector. The main thread notes which blocking step it is in (a
//! font read from the card, a render, a panel wait, a log write, a sysfs
//! read that goes through an I2C driver…) and a helper thread fires when an
//! armed step has lasted longer than its budget. Firing shows the step on
//! the panel, writes it to the log and exits with the watchdog code, so the
//! launcher starts the reader again instead of the user reaching for the
//! reset pinhole, and the next log says where the reader was stuck. Steps
//! that may legitimately take long (waiting for input, suspend, the USB
//! export) are never armed.
//!
//! The same thread catches two more things the phase alone would miss:
//!
//! - a busy loop: the main thread burning CPU for most of a budget, in any
//!   phase (a dead descriptor making `poll` return at once for ever looked
//!   exactly like a freeze);
//! - the main thread stuck inside the kernel, where nothing in this process
//!   can help: the thread writes a heartbeat file in `/tmp` (RAM) as long as
//!   the main thread looks healthy, and the launcher reboots the device when
//!   that stops. An armed step that runs over a quarter of its budget is
//!   logged as slow, as early evidence of a card or panel going bad.
//!
//! Only the main thread enters phases; nested guards restore the enclosing
//! phase when dropped, so a font load inside a render shows as the font
//! load while it lasts and as the render afterwards.

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Polling for input, dozing, or otherwise waiting on purpose.
    Idle,
    /// Inside the kernel's suspend (any length).
    Suspend,
    /// Kobo's USB export script (runs until the cable is pulled).
    Usb,
    /// Opening a device node (framebuffer, input, FIFO) and its ioctls.
    Open,
    /// Reading or writing sysfs (power supplies, suspend knobs, touch re-arm):
    /// these go through drivers that talk I2C and can stall.
    Sysfs,
    /// Reading a page font from the card (`detail` = font id).
    Font,
    /// Reading a sleep card or a pack file.
    Read,
    /// Laying out and drawing a screen (`detail` = page, 0 for other screens).
    Render,
    /// Waiting for the panel to finish an update (`detail` = marker).
    PanelWait,
    /// Submitting a panel update.
    PanelUpdate,
    /// Appending to the log file.
    Log,
    /// Writing the state file (or another small file on the card).
    State,
    /// `sync()` of the user partition.
    Sync,
    /// Running an external command (dmesg, find).
    Exec,
    /// One step of Wi-Fi or network work (a driver load, a DHCP lease, a
    /// request, a chunk of a download). Has its own, longer budget.
    Net,
}

/// The budget of a network step. The longest is setting the clock: three
/// NTP servers (DNS and a 3 s wait each), then HTTPS to the update server
/// for the time zone (DNS, a 20 s connect and 20 s reads), about two
/// minutes on a network that answers nothing.
const NET_BUDGET: Duration = Duration::from_secs(180);

impl Phase {
    fn armed(self) -> bool {
        !matches!(self, Phase::Idle | Phase::Suspend | Phase::Usb)
    }

    /// How long an armed step may last.
    fn budget(self, base: Duration) -> Duration {
        match self {
            Phase::Net => base.max(NET_BUDGET),
            _ => base,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Suspend => "suspend",
            Phase::Usb => "usb export",
            Phase::Open => "device open",
            Phase::Sysfs => "sysfs",
            Phase::Font => "font read",
            Phase::Read => "file read",
            Phase::Render => "render",
            Phase::PanelWait => "panel wait",
            Phase::PanelUpdate => "panel update",
            Phase::Log => "log write",
            Phase::State => "state write",
            Phase::Sync => "sync",
            Phase::Exec => "exec",
            Phase::Net => "network",
        }
    }

    /// Phases whose `detail` means something.
    fn detailed(self) -> bool {
        matches!(self, Phase::Font | Phase::Render | Phase::PanelWait | Phase::PanelUpdate)
    }
}

struct State {
    phase: Phase,
    detail: u32,
    since: Instant,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn lock() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Restores the enclosing phase when dropped.
pub struct Guard {
    prev: (Phase, u32),
}

impl Drop for Guard {
    fn drop(&mut self) {
        set(self.prev.0, self.prev.1);
    }
}

/// Enter `phase` until the returned guard is dropped.
#[must_use]
pub fn enter(phase: Phase, detail: u32) -> Guard {
    let mut s = lock();
    let prev = s.as_ref().map(|s| (s.phase, s.detail)).unwrap_or((Phase::Idle, 0));
    *s = Some(State { phase, detail, since: Instant::now() });
    Guard { prev }
}

/// Enter `phase` with no automatic return (the main loop's idle state).
pub fn set(phase: Phase, detail: u32) {
    *lock() = Some(State { phase, detail, since: Instant::now() });
}

/// What the main thread is doing right now and since when.
pub fn current() -> (Phase, u32, Instant) {
    match lock().as_ref() {
        Some(s) => (s.phase, s.detail, s.since),
        None => (Phase::Idle, 0, Instant::now()),
    }
}

/// What the watchdog found.
#[derive(Clone, Debug)]
pub struct Fired {
    pub phase: Phase,
    pub detail: u32,
    /// How long the step has lasted, or the window of the busy loop.
    pub for_: Duration,
    /// A busy loop rather than a blocked step: `cpu` of the last `for_`
    /// went to the main thread.
    pub cpu: Option<Duration>,
}

impl Fired {
    fn what(&self) -> String {
        if self.phase.detailed() {
            format!("{} {}", self.phase.name(), self.detail)
        } else {
            self.phase.name().to_string()
        }
    }

    /// For the log: `stuck 23.0 s in font read 444` or
    /// `busy for 17.2 s of the last 20.0 s (in idle)`.
    pub fn describe(&self) -> String {
        match self.cpu {
            Some(cpu) => format!("busy for {:.1} s of the last {:.1} s (in {})", cpu.as_secs_f64(), self.for_.as_secs_f64(), self.what()),
            None => format!("stuck {:.1} s in {}", self.for_.as_secs_f64(), self.what()),
        }
    }

    /// For the panel, in the UI font's capitals.
    pub fn panel_line(&self) -> String {
        match self.cpu {
            Some(_) => format!("BUSY LOOP IN {}", self.what().to_uppercase()),
            None => format!("STUCK {} S IN {}", self.for_.as_secs(), self.what().to_uppercase()),
        }
    }
}

pub struct Hooks {
    /// An armed step longer than this is a hang.
    pub budget: Duration,
    /// An armed step longer than this is reported as slow (a quarter of
    /// the budget when None; the developer log sets it low). Network
    /// steps keep the quarter: each takes seconds by nature.
    pub slow_after: Option<Duration>,
    /// Written every tick while the main thread looks healthy (RAM file
    /// system; the launcher watches it).
    pub heartbeat: Option<PathBuf>,
    /// An armed step over a quarter of the budget; called once per step.
    /// Must not block (runs on the watchdog thread).
    pub on_slow: Box<dyn Fn(&Fired) + Send>,
    /// Runs once, on the watchdog thread; expected not to return (it ends
    /// the process).
    pub on_fire: Box<dyn FnOnce(Fired) + Send>,
}

const TICK: Duration = Duration::from_millis(500);
/// A main thread that used this share of a budget's worth of wall time as
/// CPU is looping, whatever phase it reports: no legitimate step on this
/// device needs more than a few seconds of CPU in a row.
const SPIN_SHARE: f64 = 0.8;

/// CPU time of the main thread (= the process's own tid) from procfs.
fn main_cpu(stat_path: &str, hz: f64) -> Option<Duration> {
    let stat = fs::read_to_string(stat_path).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace();
    // After the comm field: state ppid pgrp session tty tpgid flags minflt
    // cminflt majflt cmajflt utime stime …
    let utime: f64 = fields.nth(11)?.parse().ok()?;
    let stime: f64 = fields.next()?.parse().ok()?;
    Some(Duration::from_secs_f64((utime + stime) / hz))
}

fn uptime_secs() -> Option<String> {
    let up = fs::read_to_string("/proc/uptime").ok()?;
    up.split([' ', '.']).next().map(|s| s.to_string())
}

/// Start the watchdog thread.
pub fn start(hooks: Hooks) {
    let Hooks { budget, slow_after, heartbeat, on_slow, on_fire } = hooks;
    let spawned = std::thread::Builder::new().name("watchdog".into()).stack_size(64 * 1024).spawn(move || {
        let stat_path = format!("/proc/self/task/{}/stat", std::process::id());
        let hz = match unsafe { libc::sysconf(libc::_SC_CLK_TCK) } {
            n if n > 0 => n as f64,
            _ => 100.0,
        };
        let mut hb = heartbeat.and_then(|p| File::create(p).ok());
        let mut warned: Option<(Phase, u32, Instant)> = None;
        let mut window: Option<(Instant, Duration)> = None;
        loop {
            std::thread::sleep(TICK);
            let (phase, detail, since) = current();
            let for_ = since.elapsed();
            if phase.armed() {
                let limit = phase.budget(budget);
                if for_ > limit {
                    on_fire(Fired { phase, detail, for_, cpu: None });
                    return;
                }
                let slow = match slow_after {
                    Some(s) if phase != Phase::Net => s,
                    _ => limit / 4,
                };
                if for_ > slow && warned != Some((phase, detail, since)) {
                    warned = Some((phase, detail, since));
                    on_slow(&Fired { phase, detail, for_, cpu: None });
                }
            }
            if let Some(cpu) = main_cpu(&stat_path, hz) {
                match window {
                    None => window = Some((Instant::now(), cpu)),
                    Some((t0, cpu0)) => {
                        let wall = t0.elapsed();
                        if wall >= budget {
                            let used = cpu.saturating_sub(cpu0);
                            if used.as_secs_f64() >= SPIN_SHARE * wall.as_secs_f64() {
                                on_fire(Fired { phase, detail, for_: wall, cpu: Some(used) });
                                return;
                            }
                            window = Some((Instant::now(), cpu));
                        }
                    }
                }
            }
            if let (Some(f), Some(up)) = (hb.as_mut(), uptime_secs()) {
                let _ = f.seek(SeekFrom::Start(0));
                let _ = f.set_len(0);
                let _ = writeln!(f, "{up}");
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("watchdog thread not started: {e}");
    }
}
