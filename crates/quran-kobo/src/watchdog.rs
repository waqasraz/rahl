//! Hang detector. The main thread notes which blocking step it is in (a
//! font read from the card, a render, a panel wait, a log write…) and a
//! helper thread fires when an armed step has lasted longer than its budget.
//! Firing shows the step on the panel, writes it to the log and exits with
//! the restart code, so the launcher starts the reader again instead of the
//! user reaching for the reset pinhole, and the next log says where the
//! reader was stuck. Steps that may legitimately take long (waiting for
//! input, suspend, the USB export) are never armed.
//!
//! Only the main thread enters phases; nested guards restore the enclosing
//! phase when dropped, so a font load inside a render shows as the font
//! load while it lasts and as the render afterwards.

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
    /// Writing the state file.
    State,
    /// `sync()` of the user partition.
    Sync,
    /// Running an external command (dmesg).
    Exec,
}

impl Phase {
    fn armed(self) -> bool {
        !matches!(self, Phase::Idle | Phase::Suspend | Phase::Usb)
    }

    pub fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Suspend => "suspend",
            Phase::Usb => "usb export",
            Phase::Font => "font read",
            Phase::Read => "file read",
            Phase::Render => "render",
            Phase::PanelWait => "panel wait",
            Phase::PanelUpdate => "panel update",
            Phase::Log => "log write",
            Phase::State => "state write",
            Phase::Sync => "sync",
            Phase::Exec => "exec",
        }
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

/// What the main thread is doing right now and for how long.
pub fn current() -> (Phase, u32, Duration) {
    match lock().as_ref() {
        Some(s) => (s.phase, s.detail, s.since.elapsed()),
        None => (Phase::Idle, 0, Duration::ZERO),
    }
}

/// Start the watchdog thread. `on_fire` runs once, on that thread, when an
/// armed phase has lasted longer than `budget`; it is expected not to
/// return (it ends the process).
pub fn start(budget: Duration, on_fire: impl FnOnce(Phase, u32, Duration) + Send + 'static) {
    let spawned = std::thread::Builder::new().name("watchdog".into()).stack_size(64 * 1024).spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let (phase, detail, for_) = current();
            if phase.armed() && for_ > budget {
                on_fire(phase, detail, for_);
                return;
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("watchdog thread not started: {e}");
    }
}
