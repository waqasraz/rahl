//! Double taps, for every frontend alike.
//!
//! A touch panel reports single taps. On the reading screen a double tap
//! magnifies a line (see [`crate::app::Zoom`]), so a tap there is held for a
//! moment: a second tap close by in that time makes the pair one
//! [`Event::DoubleTap`], otherwise the held tap goes through as it was. Other
//! screens get their taps at once ([`App::holds_taps`] says which).
//!
//! [`App::holds_taps`]: crate::app::App::holds_taps

use crate::app::Event;

/// How long a tap waits for a second one, in milliseconds (KOReader and
/// most e-readers use about this).
pub const DOUBLE_TAP_MS: u32 = 300;
/// Farthest the second tap may land from the first, in pixels per axis.
pub const DOUBLE_TAP_SLOP: u16 = 60;
/// A held tap not handed over this long after it was fed is dropped
/// rather than delivered (the device slept with one held, say).
const STALE_MS: u32 = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapGate {
    /// Milliseconds a tap waits; 0 turns double taps off (no delay).
    pub window_ms: u32,
    /// The held tap: where, when it happened, when it was fed.
    held: Option<(u16, u16, u32, u32)>,
}

impl Default for TapGate {
    fn default() -> Self {
        TapGate::new(DOUBLE_TAP_MS)
    }
}

impl TapGate {
    pub const fn new(window_ms: u32) -> Self {
        TapGate { window_ms, held: None }
    }

    /// A tap is waiting for its second.
    pub fn pending(&self) -> bool {
        self.held.is_some()
    }

    /// Milliseconds from `now` until [`poll`](Self::poll) releases the held
    /// tap, if one is held.
    pub fn due_in(&self, now: u32) -> Option<u32> {
        self.held.map(|(_, _, t, _)| self.window_ms.saturating_sub(now.wrapping_sub(t)))
    }

    /// Feed one input event at `now` (milliseconds, any wrapping clock).
    /// `hold` = the app wants double taps now ([`App::holds_taps`]). Returns
    /// the events to hand to the app, in order: a held tap that another
    /// input overtakes goes first, so nothing is lost or reordered.
    ///
    /// [`App::holds_taps`]: crate::app::App::holds_taps
    pub fn feed(&mut self, ev: Event, now: u32, hold: bool) -> [Option<Event>; 2] {
        self.feed_at(ev, now, now, hold)
    }

    /// [`feed`](Self::feed) for an event that happened at `at`, earlier than
    /// `now` (input queued while the frontend was busy drawing): the double
    /// tap test uses the times the taps happened, so two taps a second apart
    /// stay two taps however late they arrive.
    pub fn feed_at(&mut self, ev: Event, at: u32, now: u32, hold: bool) -> [Option<Event>; 2] {
        let Event::Tap { x, y } = ev else {
            return [self.take(), Some(ev)];
        };
        if !hold || self.window_ms == 0 {
            return [self.take(), Some(ev)];
        }
        match self.held.take() {
            Some((hx, hy, t, _)) if at.wrapping_sub(t) <= self.window_ms && hx.abs_diff(x) <= DOUBLE_TAP_SLOP && hy.abs_diff(y) <= DOUBLE_TAP_SLOP => {
                [Some(Event::DoubleTap { x: hx, y: hy }), None]
            }
            old => {
                self.held = Some((x, y, at, now));
                [old.map(|(x, y, _, _)| Event::Tap { x, y }), None]
            }
        }
    }

    /// The held tap, once its wait is over (call this whenever the frontend
    /// wakes; [`due_in`](Self::due_in) says when that should be).
    pub fn poll(&mut self, now: u32) -> Option<Event> {
        let (x, y, t, fed) = self.held?;
        if now.wrapping_sub(t) < self.window_ms {
            return None;
        }
        self.held = None;
        (now.wrapping_sub(fed) <= self.window_ms + STALE_MS).then_some(Event::Tap { x, y })
    }

    /// Forget a held tap (the device is going to sleep).
    pub fn cancel(&mut self) {
        self.held = None;
    }

    fn take(&mut self) -> Option<Event> {
        self.held.take().map(|(x, y, _, _)| Event::Tap { x, y })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Event = Event::Tap { x: 100, y: 400 };

    #[test]
    fn two_taps_close_together_are_a_double_tap() {
        let mut g = TapGate::default();
        assert_eq!(g.feed(T, 1000, true), [None, None]);
        assert!(g.pending());
        assert_eq!(g.feed(Event::Tap { x: 120, y: 380 }, 1200, true), [Some(Event::DoubleTap { x: 100, y: 400 }), None]);
        assert!(!g.pending());
        assert_eq!(g.poll(2000), None);
    }

    #[test]
    fn a_lone_tap_goes_through_after_the_wait() {
        let mut g = TapGate::default();
        g.feed(T, u32::MAX - 100, true); // the clock wraps meanwhile
        assert_eq!(g.due_in(u32::MAX - 100), Some(DOUBLE_TAP_MS));
        assert_eq!(g.poll(50), None);
        assert_eq!(g.poll(DOUBLE_TAP_MS - 101), Some(T));
        assert_eq!(g.poll(5000), None);
    }

    #[test]
    fn late_taps_keep_their_own_times() {
        let mut g = TapGate::default();
        // Two taps 600 ms apart, both handed over 3 s later: two taps, and
        // the second is not dropped as stale.
        assert_eq!(g.feed_at(T, 0, 3000, true), [None, None]);
        assert_eq!(g.feed_at(T, 600, 3000, true), [Some(T), None]);
        assert_eq!(g.poll(3001), Some(T));
        // 200 ms apart, late: still a double tap.
        g.feed_at(T, 5000, 8000, true);
        assert_eq!(g.feed_at(T, 5200, 8000, true), [Some(Event::DoubleTap { x: 100, y: 400 }), None]);
    }

    #[test]
    fn far_or_late_second_taps_are_two_taps() {
        let mut g = TapGate::default();
        g.feed(T, 0, true);
        let far = Event::Tap { x: 400, y: 400 };
        assert_eq!(g.feed(far, 100, true), [Some(T), None], "the first goes, the second waits");
        assert_eq!(g.poll(100 + DOUBLE_TAP_MS), Some(far));
        g.feed(T, 0, true);
        assert_eq!(g.feed(T, DOUBLE_TAP_MS + 1, true), [Some(T), None]);
    }

    #[test]
    fn other_input_and_other_screens_do_not_wait() {
        let mut g = TapGate::default();
        assert_eq!(g.feed(T, 0, false), [None, Some(T)]);
        g.feed(T, 0, true);
        assert_eq!(g.feed(Event::Next, 10, true), [Some(T), Some(Event::Next)], "the held tap comes first");
        let mut off = TapGate::new(0);
        assert_eq!(off.feed(T, 0, true), [None, Some(T)]);
    }

    #[test]
    fn a_stale_tap_is_dropped() {
        let mut g = TapGate::default();
        g.feed(T, 0, true);
        assert_eq!(g.poll(DOUBLE_TAP_MS + STALE_MS + 1), None);
        assert!(!g.pending());
    }
}
