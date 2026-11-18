//! evdev input: the touch panel (taps and horizontal swipes) and the key
//! device (power button). Raw touch coordinates are scaled from the
//! device-reported ranges and mapped with configurable swap/mirror flags, so
//! a panel wired differently is a config change, not a rebuild.

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::time::Instant;

use crate::watchdog::{self, Phase};

const EV_SYN: u16 = 0;
/// End of one report (a frame of events).
const SYN_REPORT: u16 = 0;
/// End of one contact inside a multi-touch protocol A report (the Glo HD's
/// zForce panel sends one after each finger).
const SYN_MT_REPORT: u16 = 2;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_PRESSURE: u16 = 0x18;
const ABS_MT_TOUCH_MAJOR: u16 = 0x30;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const ABS_MT_PRESSURE: u16 = 0x3a;
const BTN_TOUCH: u16 = 0x14a;
pub const KEY_POWER: u16 = 116;
/// The sleep cover's hall sensor (Glo HD): 1 = closed, 0 = opened.
pub const KEY_COVER: u16 = 59;

/// A key event that asks to wake: the power button pressed, or the sleep
/// cover opened.
pub fn wakes(e: &RawEvent) -> bool {
    e.kind == EV_KEY && ((e.code == KEY_POWER && e.value != 0) || cover_opened(e))
}

/// The sleep cover opened: always the user's (the kernel's own key events
/// after a resume are power presses).
pub fn cover_opened(e: &RawEvent) -> bool {
    e.kind == EV_KEY && e.code == KEY_COVER && e.value == 0
}

/// `struct input_event` on 32-bit ARM with a 32-bit `timeval`.
const EVENT_SIZE: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct RawEvent {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

pub struct Device {
    file: File,
    buf: Vec<u8>,
    fill: usize,
    path: String,
}

impl Device {
    pub fn open(path: &str) -> io::Result<Self> {
        let _phase = watchdog::enter(Phase::Open, 0);
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
        Ok(Device { file, buf: vec![0u8; EVENT_SIZE * 64], fill: 0, path: path.to_string() })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Open the node again after `POLLHUP`/`POLLNVAL` (the driver dropped
    /// and re-registered the device, typically across a resume).
    pub fn reopen(&mut self) -> io::Result<()> {
        let _phase = watchdog::enter(Phase::Open, 0);
        self.file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&self.path)?;
        self.fill = 0;
        Ok(())
    }

    pub fn fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    /// Drain everything currently readable.
    pub fn read_events(&mut self, out: &mut Vec<RawEvent>) {
        loop {
            match self.file.read(&mut self.buf[self.fill..]) {
                Ok(0) => break,
                Ok(n) => {
                    self.fill += n;
                    let whole = self.fill / EVENT_SIZE * EVENT_SIZE;
                    for rec in self.buf[..whole].chunks_exact(EVENT_SIZE) {
                        out.push(RawEvent {
                            kind: u16::from_le_bytes([rec[8], rec[9]]),
                            code: u16::from_le_bytes([rec[10], rec[11]]),
                            value: i32::from_le_bytes([rec[12], rec[13], rec[14], rec[15]]),
                        });
                    }
                    let rest = self.fill - whole;
                    self.buf.copy_within(whole..self.fill, 0);
                    self.fill = rest;
                    if whole == 0 {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    /// (min, max) of an absolute axis via EVIOCGABS, if the device reports it.
    pub fn abs_range(&self, axis: u16) -> Option<(i32, i32)> {
        #[repr(C)]
        #[derive(Default)]
        struct AbsInfo {
            value: i32,
            minimum: i32,
            maximum: i32,
            fuzz: i32,
            flat: i32,
            resolution: i32,
        }
        let mut info = AbsInfo::default();
        let req: u32 = (2 << 30) | ((core::mem::size_of::<AbsInfo>() as u32) << 16) | ((b'E' as u32) << 8) | (0x40 + axis as u32);
        let r = unsafe { libc::ioctl(self.fd(), req as _, &mut info as *mut AbsInfo) };
        if r < 0 || info.maximum <= info.minimum {
            None
        } else {
            Some((info.minimum, info.maximum))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchMap {
    pub swap_xy: bool,
    pub mirror_x: bool,
    pub mirror_y: bool,
    /// Scale raw values by the EVIOCGABS ranges. Off by default: Kobo's
    /// drivers emit screen pixels directly (what KOReader relies on) and
    /// their declared ranges are not always trustworthy.
    pub scale: bool,
}

impl TouchMap {
    /// Parse "swapxy,mirrorx,mirrory,scale" (any subset, any order).
    pub fn parse(s: &str) -> Self {
        let mut m = TouchMap { swap_xy: false, mirror_x: false, mirror_y: false, scale: false };
        for t in s.split(',').map(str::trim) {
            match t {
                "swapxy" => m.swap_xy = true,
                "mirrorx" => m.mirror_x = true,
                "mirrory" => m.mirror_y = true,
                "scale" => m.scale = true,
                _ => {}
            }
        }
        m
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    Tap { x: u16, y: u16 },
    Swipe { dx: i16 },
    /// Vertical swipe; `forward` = finger moved up.
    Scroll { forward: bool },
}

/// One contact of a protocol A report, as far as it said.
#[derive(Clone, Copy, Debug, Default)]
struct Contact {
    id: Option<i32>,
    /// Down or lifted, when the report said (a contact listed is down).
    down: Option<bool>,
    x: Option<i32>,
    y: Option<i32>,
}

impl Contact {
    fn live(&self) -> bool {
        self.down != Some(false)
    }

    fn point(&self) -> Option<(i32, i32)> {
        self.x.zip(self.y)
    }
}

pub struct Touch {
    pub dev: Device,
    range_x: Option<(i32, i32)>,
    range_y: Option<(i32, i32)>,
    pub map: TouchMap,
    width: i32,
    height: i32,
    raw_x: i32,
    raw_y: i32,
    have_xy: bool,
    down: bool,
    saw_btn_touch: bool,
    /// Any EV_ABS seen since the last SYN_REPORT (an empty frame while
    /// down is a protocol-A lift-off).
    abs_in_frame: bool,
    /// Contacts finished in this report (SYN_MT_REPORT): only the first
    /// finger's position and state count.
    contacts: u8,
    /// The tracking id of the finger the gesture began with. In a report
    /// of contacts one by one (protocol A) that finger's own entry decides
    /// whether the gesture goes on, whatever the order or BTN_TOUCH (one
    /// for the whole frame) say: another finger listed first, lifting or
    /// still down, neither ends it nor moves it.
    gesture_id: Option<i32>,
    /// This report's contacts so far, and the one being read.
    frame: Vec<Contact>,
    cur: Contact,
    /// The gesture ended with another finger still down: none starts until
    /// every finger is up.
    wait_all_up: bool,
    start: Option<(i32, i32, Instant)>,
    pub last_raw: (i32, i32),
    /// How long the finger was down for the last gesture (developer log).
    pub last_hold_ms: u64,
}

impl Touch {
    /// Open the touch panel at `path` for a `width`×`height` screen, reading
    /// its axis ranges for `map`'s scaling.
    pub fn open(path: &str, map: TouchMap, width: usize, height: usize) -> io::Result<Self> {
        let _phase = watchdog::enter(Phase::Open, 0);
        let dev = Device::open(path)?;
        let range_x = dev.abs_range(ABS_X).or_else(|| dev.abs_range(ABS_MT_POSITION_X));
        let range_y = dev.abs_range(ABS_Y).or_else(|| dev.abs_range(ABS_MT_POSITION_Y));
        Ok(Touch {
            dev,
            range_x,
            range_y,
            map,
            width: width as i32,
            height: height as i32,
            raw_x: 0,
            raw_y: 0,
            have_xy: false,
            down: false,
            saw_btn_touch: false,
            abs_in_frame: false,
            contacts: 0,
            gesture_id: None,
            frame: Vec::new(),
            cur: Contact::default(),
            wait_all_up: false,
            start: None,
            last_raw: (0, 0),
            last_hold_ms: 0,
        })
    }

    pub fn describe(&self) -> String {
        format!("touch ranges x={:?} y={:?} map={:?}", self.range_x, self.range_y, self.map)
    }

    fn scale(v: i32, range: Option<(i32, i32)>, dim: i32) -> i32 {
        let s = match range {
            Some((lo, hi)) if hi > lo => ((v - lo) as i64 * (dim - 1) as i64 / (hi - lo) as i64) as i32,
            _ => v,
        };
        s.clamp(0, dim - 1)
    }

    /// Raw → logical screen coordinates.
    pub fn map_point(&self, rx: i32, ry: i32) -> (i32, i32) {
        let (ax, ay, rgx, rgy) = if self.map.swap_xy { (ry, rx, self.range_y, self.range_x) } else { (rx, ry, self.range_x, self.range_y) };
        let (rgx, rgy) = if self.map.scale { (rgx, rgy) } else { (None, None) };
        let mut x = Self::scale(ax, rgx, self.width);
        let mut y = Self::scale(ay, rgy, self.height);
        if self.map.mirror_x {
            x = self.width - 1 - x;
        }
        if self.map.mirror_y {
            y = self.height - 1 - y;
        }
        (x, y)
    }

    /// End the gesture begun at `start` with the finger at `x, y`.
    fn finish(&mut self, x: i32, y: i32, out: &mut Vec<Gesture>) {
        let Some((sx, sy, since)) = self.start.take() else { return };
        self.gesture_id = None;
        self.last_hold_ms = since.elapsed().as_millis() as u64;
        let (dx, dy) = (x - sx, y - sy);
        if dx.abs() > self.width / 8 && dy.abs() < dx.abs() {
            out.push(Gesture::Swipe { dx: dx.clamp(-32000, 32000) as i16 });
        } else if dy.abs() > self.height / 10 && dx.abs() < dy.abs() {
            out.push(Gesture::Scroll { forward: dy < 0 });
        } else {
            out.push(Gesture::Tap { x: sx as u16, y: sy as u16 });
        }
    }

    /// A report of contacts one by one (protocol A): follow the gesture's
    /// own finger by its id. True when the report is dealt with; false
    /// leaves it to the single-touch reading (contacts without ids).
    fn contacts_frame(&mut self, frame: &[Contact], out: &mut Vec<Gesture>) -> bool {
        let any_down = frame.iter().any(Contact::live);
        if let (Some(g), Some(_)) = (self.gesture_id, self.start) {
            match frame.iter().find(|c| c.id == Some(g)) {
                // Still down: the gesture goes on at its point.
                Some(c) if c.live() => {
                    if let Some((x, y)) = c.point() {
                        (self.raw_x, self.raw_y) = (x, y);
                        self.last_raw = (x, y);
                    }
                }
                // Lifted (at its own point when it gave one) or gone from
                // the report (where it last was). Another finger still down
                // starts nothing until every finger is up.
                owner => {
                    if let Some(p) = owner.and_then(Contact::point) {
                        self.last_raw = p;
                    }
                    let (x, y) = self.map_point(self.last_raw.0, self.last_raw.1);
                    self.finish(x, y, out);
                    self.wait_all_up = any_down;
                }
            }
            return true;
        }
        if self.wait_all_up {
            if !any_down {
                self.wait_all_up = false;
            }
            return true;
        }
        if self.start.is_some() {
            // Begun without an id: the single-touch reading ends it.
            return false;
        }
        // A gesture begins with the first finger down that says where.
        if let Some(c) = frame.iter().find(|c| c.live() && c.point().is_some()) {
            let (rx, ry) = c.point().unwrap_or_default();
            (self.raw_x, self.raw_y) = (rx, ry);
            self.have_xy = true;
            self.last_raw = (rx, ry);
            let (x, y) = self.map_point(rx, ry);
            self.start = Some((x, y, Instant::now()));
            self.gesture_id = c.id.filter(|&id| id >= 0);
        }
        true
    }

    /// Feed raw events; returns completed gestures.
    pub fn process(&mut self, events: &[RawEvent], out: &mut Vec<Gesture>) {
        for ev in events {
            if ev.kind == EV_ABS {
                self.abs_in_frame = true;
            }
            // A second finger's contact (protocol A) is ignored: its
            // position would move the first finger's, its lift lift it.
            let first = self.contacts == 0;
            match (ev.kind, ev.code) {
                (EV_ABS, ABS_X) => {
                    self.raw_x = ev.value;
                    self.have_xy = true;
                }
                (EV_ABS, ABS_Y) => {
                    self.raw_y = ev.value;
                    self.have_xy = true;
                }
                (EV_ABS, ABS_MT_POSITION_X) => {
                    self.cur.x = Some(ev.value);
                    if first {
                        self.raw_x = ev.value;
                        self.have_xy = true;
                    }
                }
                (EV_ABS, ABS_MT_POSITION_Y) => {
                    self.cur.y = Some(ev.value);
                    if first {
                        self.raw_y = ev.value;
                        self.have_xy = true;
                    }
                }
                (EV_ABS, ABS_MT_TRACKING_ID) => {
                    self.cur.id = Some(ev.value);
                    if ev.value < 0 {
                        self.cur.down = Some(false);
                    }
                    if first && !self.saw_btn_touch {
                        self.down = ev.value >= 0;
                    }
                }
                (EV_ABS, ABS_MT_PRESSURE) | (EV_ABS, ABS_MT_TOUCH_MAJOR) => {
                    self.cur.down = Some(self.cur.down != Some(false) && ev.value > 0);
                    if first && !self.saw_btn_touch {
                        self.down = ev.value > 0;
                    }
                }
                (EV_ABS, ABS_PRESSURE) if !self.saw_btn_touch => self.down = ev.value > 0,
                (EV_KEY, BTN_TOUCH) => {
                    self.saw_btn_touch = true;
                    self.down = ev.value != 0;
                }
                (EV_SYN, SYN_MT_REPORT) => {
                    self.contacts = self.contacts.saturating_add(1);
                    let c = core::mem::take(&mut self.cur);
                    // A bare report (no contact in it) is not a finger.
                    if c.id.is_some() || c.down.is_some() || c.point().is_some() {
                        self.frame.push(c);
                    }
                }
                (EV_SYN, SYN_REPORT) => {
                    let per_contact = self.contacts > 0;
                    self.contacts = 0;
                    self.cur = Contact::default();
                    let frame = core::mem::take(&mut self.frame);
                    if self.down && !self.abs_in_frame && !self.saw_btn_touch {
                        self.down = false;
                    }
                    self.abs_in_frame = false;
                    if per_contact && self.contacts_frame(&frame, out) {
                        continue;
                    }
                    if self.wait_all_up {
                        if !self.down {
                            self.wait_all_up = false;
                        }
                        continue;
                    }
                    if self.have_xy {
                        self.last_raw = (self.raw_x, self.raw_y);
                    }
                    let (x, y) = self.map_point(self.raw_x, self.raw_y);
                    match (self.down, self.start) {
                        (true, None) if self.have_xy => {
                            self.start = Some((x, y, Instant::now()));
                            self.gesture_id = None;
                        }
                        (false, Some(_)) => self.finish(x, y, out),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One input event.
    fn ev(kind: u16, code: u16, value: i32) -> RawEvent {
        RawEvent { kind, code, value }
    }

    /// One report of the Glo HD's zForce panel (protocol A, as its kernel
    /// driver writes it): each finger then SYN_MT_REPORT, then the
    /// single-touch summary and SYN_REPORT.
    fn zforce(fingers: &[(i32, i32, i32, bool)]) -> Vec<RawEvent> {
        zforce_btn(fingers, fingers.iter().any(|f| f.3))
    }

    /// A zForce report whose frame-wide BTN_TOUCH is `btn`, whatever the
    /// fingers say (the driver can clear it while a finger is still down).
    fn zforce_btn(fingers: &[(i32, i32, i32, bool)], btn: bool) -> Vec<RawEvent> {
        let mut out = Vec::new();
        for &(id, x, y, down) in fingers {
            out.push(ev(EV_ABS, ABS_MT_TRACKING_ID, id));
            out.push(ev(EV_ABS, ABS_MT_TOUCH_MAJOR, down as i32));
            out.push(ev(EV_ABS, ABS_MT_POSITION_X, x));
            out.push(ev(EV_ABS, ABS_MT_POSITION_Y, y));
            out.push(ev(EV_SYN, SYN_MT_REPORT, 0));
        }
        out.push(ev(EV_ABS, ABS_PRESSURE, if btn { 1024 } else { 0 }));
        out.push(ev(EV_KEY, BTN_TOUCH, btn as i32));
        out.push(ev(EV_SYN, SYN_REPORT, 0));
        out
    }

    /// A touch decoder set up as on the Glo HD (portrait, swap and mirror).
    fn glohd_touch() -> Touch {
        // Portrait 1072×1448 from the panel's landscape axes: swap, mirror x.
        let mut t = Touch::open("/dev/null", TouchMap::parse("swapxy,mirrorx"), 1072, 1448).unwrap();
        t.range_x = None;
        t.range_y = None;
        t
    }

    /// A tap lands where the finger was.
    #[test]
    fn a_glohd_tap_lands_where_the_finger_was() {
        let mut t = glohd_touch();
        let mut out = Vec::new();
        // Raw x runs along the long side, raw y across it.
        t.process(&zforce(&[(1, 1000, 100, true)]), &mut out);
        t.process(&zforce(&[(1, 1002, 101, false)]), &mut out);
        assert_eq!(out, vec![Gesture::Tap { x: 1071 - 100, y: 1000 }]);
    }

    /// A second finger neither moves nor lifts the first.
    #[test]
    fn a_second_finger_does_not_move_or_lift_the_first() {
        let mut t = glohd_touch();
        let mut out = Vec::new();
        t.process(&zforce(&[(1, 700, 500, true)]), &mut out);
        // A second finger far away, then lifted, while the first stays.
        t.process(&zforce(&[(1, 702, 500, true), (2, 100, 1000, true)]), &mut out);
        t.process(&zforce(&[(1, 703, 501, true), (2, 100, 1000, false)]), &mut out);
        assert!(out.is_empty(), "{out:?}");
        t.process(&zforce(&[(1, 704, 501, false)]), &mut out);
        assert_eq!(out, vec![Gesture::Tap { x: 1071 - 500, y: 700 }]);
    }

    /// The first finger lifting while a second stays down ends its own
    /// gesture where it lifted (a tap), not where the second one lifts.
    #[test]
    fn the_first_finger_lifting_ends_its_own_gesture() {
        let mut t = glohd_touch();
        let mut out = Vec::new();
        t.process(&zforce(&[(1, 700, 900, true)]), &mut out);
        t.process(&zforce(&[(1, 700, 900, false), (2, 700, 300, true)]), &mut out);
        assert_eq!(out, vec![Gesture::Tap { x: 1071 - 900, y: 700 }]);
        // The remaining finger, still down and moving, starts nothing.
        t.process(&zforce(&[(2, 700, 350, true)]), &mut out);
        t.process(&zforce(&[(2, 300, 350, true)]), &mut out);
        t.process(&zforce(&[(2, 300, 350, false)]), &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        // The next touch is a fresh gesture.
        t.process(&zforce(&[(3, 500, 500, true)]), &mut out);
        t.process(&zforce(&[(3, 500, 500, false)]), &mut out);
        assert_eq!(out[1..], [Gesture::Tap { x: 1071 - 500, y: 500 }]);
    }

    /// A second finger that is first in the report once the first has gone
    /// (no lift reported) does not end the gesture at its point either.
    #[test]
    fn a_finger_that_takes_over_does_not_end_the_gesture() {
        let mut t = glohd_touch();
        let mut out = Vec::new();
        t.process(&zforce(&[(1, 700, 900, true)]), &mut out);
        t.process(&zforce(&[(2, 700, 300, true)]), &mut out);
        assert_eq!(out, vec![Gesture::Tap { x: 1071 - 900, y: 700 }]);
        t.process(&zforce(&[(2, 300, 300, true)]), &mut out);
        t.process(&zforce(&[(2, 300, 300, false)]), &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
    }

    /// Another finger listed first while the gesture's own stays down does
    /// not end the gesture: it goes on to its own finger's lift.
    #[test]
    fn a_finger_listed_first_does_not_end_the_gesture() {
        let mut t = glohd_touch();
        let mut out = Vec::new();
        t.process(&zforce(&[(2, 700, 900, true)]), &mut out);
        t.process(&zforce(&[(1, 100, 100, true), (2, 700, 600, true)]), &mut out);
        t.process(&zforce(&[(1, 100, 100, true), (2, 700, 300, true)]), &mut out);
        assert!(out.is_empty(), "{out:?}");
        t.process(&zforce(&[(1, 100, 100, true), (2, 700, 300, false)]), &mut out);
        assert!(matches!(out[..], [Gesture::Swipe { dx }] if dx > 0), "{out:?}");
        t.process(&zforce(&[(1, 100, 100, false)]), &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
    }

    /// BTN_TOUCH cleared while the gesture's finger is still listed down
    /// neither ends the gesture nor lets another begin.
    #[test]
    fn a_cleared_btn_touch_with_a_finger_down_ends_nothing() {
        let mut t = glohd_touch();
        let mut out = Vec::new();
        t.process(&zforce(&[(1, 700, 900, true)]), &mut out);
        t.process(&zforce(&[(1, 700, 900, true), (2, 100, 100, true)]), &mut out);
        // The second finger lifts; the driver clears BTN_TOUCH for the frame.
        t.process(&zforce_btn(&[(1, 700, 900, true), (2, 100, 100, false)], false), &mut out);
        t.process(&zforce(&[(1, 700, 900, true)]), &mut out);
        assert!(out.is_empty(), "{out:?}");
        t.process(&zforce(&[(1, 700, 900, false)]), &mut out);
        assert_eq!(out, vec![Gesture::Tap { x: 1071 - 900, y: 700 }]);
        // The first finger lifting first, BTN_TOUCH cleared with the second
        // still down: one tap, and the second starts nothing.
        let mut out = Vec::new();
        t.process(&zforce(&[(3, 700, 900, true)]), &mut out);
        t.process(&zforce(&[(3, 700, 900, true), (4, 100, 100, true)]), &mut out);
        t.process(&zforce_btn(&[(3, 700, 900, false), (4, 100, 100, true)], false), &mut out);
        t.process(&zforce(&[(4, 100, 100, true)]), &mut out);
        t.process(&zforce(&[(4, 400, 100, true)]), &mut out);
        t.process(&zforce(&[(4, 400, 100, false)]), &mut out);
        assert_eq!(out, vec![Gesture::Tap { x: 1071 - 900, y: 700 }]);
    }

    /// A long drag across the panel is a swipe.
    #[test]
    fn a_long_drag_is_a_swipe() {
        let mut t = glohd_touch();
        let mut out = Vec::new();
        t.process(&zforce(&[(1, 700, 900, true)]), &mut out);
        t.process(&zforce(&[(1, 700, 300, false)]), &mut out);
        // Raw y 900 → 300 is x 171 → 771: rightwards.
        assert!(matches!(out[..], [Gesture::Swipe { dx }] if dx > 0), "{out:?}");
    }
}
