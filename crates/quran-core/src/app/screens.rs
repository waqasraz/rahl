//! The clock, Wi-Fi and update screens: Clock & sleep, the time-zone
//! list, Wi-Fi & updates, the network list, the keyboard, and the cards
//! shown while the platform works ([`Screen::Working`]) and after it
//! answers ([`Screen::Notice`], [`Screen::Confirm`]).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use super::keyboard::{Area, Keyboard, Outcome, Purpose};
use super::net::{Network, Reply, Request, UpdateInfo, WifiConfig};
use super::{list_page, Action, App, Event, ListTap, MenuId, Screen, SleepScreen, Ui, UI_ZOOM};
use crate::canvas::Canvas;
use crate::clock::{self, Face, Insets, Layout};
use crate::time::{self, Tz};
use crate::tzdb;
use crate::uifont;

/// Rows of the Clock & sleep screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ClockRow {
    SleepScreen,
    Format,
    Digits,
    Zone,
    Hijri,
    Preview,
}

const CLOCK_ROWS: [(ClockRow, &str); 6] = [
    (ClockRow::SleepScreen, "Sleep screen"),
    (ClockRow::Format, "Clock"),
    (ClockRow::Digits, "Digits"),
    (ClockRow::Zone, "Time zone"),
    (ClockRow::Hijri, "Hijri date"),
    (ClockRow::Preview, "Show the clock"),
];

/// Rows of the Wi-Fi & updates screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum NetRow {
    Wifi,
    SyncTime,
    Check,
    Install,
    Auto,
    Forget,
}

/// What a confirmation leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Install,
    Forget,
    /// The khatam carries on from the page being read.
    KhatamHere,
    /// A new khatam from Al-Fatiha, the one in progress set aside.
    NewKhatam,
    /// A part's memorization record goes (Memorize, Start over): its surah
    /// and first ayah.
    HifzReset(u8, u16),
}

/// Where a busy request came from, so its answer lands in the right place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// The user asked on a screen.
    Screen,
    /// Daily upkeep while the device sleeps: no screens change.
    Background,
}

/// "auto", or an IANA id from [`tzdb`].
pub const ZONE_AUTO: &str = "auto";

/// The automatic upkeep (clock, update check) runs once a day; one that
/// failed waits this long before the next try.
pub const UPKEEP_EVERY_S: i64 = 24 * 3600;
pub const UPKEEP_RETRY_S: i64 = 6 * 3600;

impl App {
    // ------------------------------------------------------------ helpers

    /// The time zone rule in effect.
    pub fn tz(&self) -> Tz {
        Tz::parse(&self.state.time.posix).unwrap_or(Tz::UTC)
    }

    /// The clock settings in effect.
    pub fn clock_prefs(&self) -> clock::Prefs {
        let s = &self.state.settings;
        clock::Prefs { h24: s.clock_24h, arabic_digits: s.arabic_digits, hijri_adjust: s.hijri_adjust }
    }

    /// The clock face for `utc` (Unix seconds) with this device's settings.
    pub fn clock_face(&self, utc: i64, battery: Option<u8>) -> Face {
        clock::face_at(utc, &self.tz(), &self.clock_prefs(), battery, Some(self.state.page))
    }

    /// The clock layout for this device's portrait screen and bezel.
    pub fn clock_layout(&self) -> Layout {
        let c = self.cfg;
        Layout::new(c.width, c.height, Insets { top: c.inset_top, right: c.inset_right, bottom: c.inset_bottom, left: c.inset_left })
    }

    /// True when sleeping should show the clock: chosen, possible, and the
    /// time is known (a clock that was never set shows the hadith instead).
    pub fn sleep_clock(&self) -> bool {
        self.state.settings.sleep_screen == SleepScreen::Clock && self.caps.clock && self.now.is_some() && clock::assets::embedded().is_some()
    }

    /// The work the app is waiting for, if any; the platform does it and
    /// answers with [`App::reply`].
    pub fn take_request(&mut self) -> Option<Request> {
        self.request.take()
    }

    /// The network a [`Request::Join`] (or any request) should use: the one
    /// being set up, else the saved one.
    pub fn join_target(&self) -> &WifiConfig {
        self.pending_wifi.as_ref().unwrap_or(&self.wifi)
    }

    /// True once `wifi` changed and should be written to `wifi.txt`.
    pub fn take_wifi_dirty(&mut self) -> bool {
        core::mem::replace(&mut self.wifi_dirty, false)
    }

    /// When the next automatic upkeep is due (Unix seconds): a day after
    /// the clock was last set, and no sooner than [`UPKEEP_RETRY_S`] after
    /// the last try, so a reader out of reach of its network does not
    /// switch Wi-Fi on over and over. None without a network to use. A
    /// time stamp ahead of `now` (left by a clock that was wrong) counts
    /// as long ago.
    pub fn upkeep_at(&self, now: i64) -> Option<i64> {
        if !(self.caps.wifi && self.wifi.is_set()) {
            return None;
        }
        let t = &self.state.time;
        let past = |at: i64| if at > now { 0 } else { at };
        Some((past(t.last_sync) + UPKEEP_EVERY_S).max(past(t.last_try) + UPKEEP_RETRY_S))
    }

    /// The upkeep may run before sleeping at `now` (the Kobo's way; the X4
    /// wakes for it at [`App::upkeep_at`]): the clock was last set 20 hours
    /// ago or more, so a reader picked up at about the same time each day
    /// still sets it daily, and the last try is [`UPKEEP_RETRY_S`] back.
    pub fn upkeep_due(&self, now: i64) -> bool {
        let t = &self.state.time;
        let since = |at: i64| if at > now { i64::MAX } else { now - at };
        self.caps.wifi && self.wifi.is_set() && since(t.last_sync) >= 20 * 3600 && since(t.last_try) >= UPKEEP_RETRY_S
    }

    /// Start the automatic upkeep (set the clock, then check for an update
    /// and, when updates are automatic, install it) without changing the
    /// screen. The try is remembered for [`App::upkeep_at`]: the platform
    /// saves the state afterwards, whatever the outcome.
    pub fn start_upkeep(&mut self) {
        if let Some(now) = self.now {
            self.state.time.last_try = now;
        }
        self.origin = Origin::Background;
        self.request = Some(Request::SyncTime);
    }

    /// A newer release the last check found: (build, version).
    pub fn known_update(&self) -> Option<(u32, &str)> {
        let t = &self.state.time;
        (t.update_build > self.firmware.1).then_some((t.update_build, t.update_version.as_str()))
    }

    fn zone_label(&self) -> String {
        let t = &self.state.time;
        let name = |id: &str| -> String {
            match tzdb::find(id) {
                Some(z) => String::from(z.label),
                // Not in the list: the city part of the IANA id.
                None => id.rsplit('/').next().unwrap_or(id).replace('_', " "),
            }
        };
        if t.zone == ZONE_AUTO {
            if t.auto_zone.is_empty() {
                String::from("automatic")
            } else {
                let mut s = String::from("auto: ");
                s.push_str(&name(&t.auto_zone));
                s
            }
        } else {
            name(&t.zone)
        }
    }

    fn busy(&mut self, req: Request) -> Action {
        if self.caps.usb_update && matches!(req, Request::CheckUpdate | Request::Install) {
            return self.notice(
                "Updates come by cable",
                alloc::vec![String::from("Connect this reader to a computer over USB and install the new version from there.")],
                Screen::Network { cursor: 0 },
            );
        }
        if matches!(req, Request::SyncTime | Request::CheckUpdate | Request::Install) && !self.wifi.is_set() {
            return self.notice(
                "Connect to Wi-Fi",
                alloc::vec![String::from("Choose Wi-Fi to add a network, then try again. Your Quran is always available offline.")],
                Screen::Network { cursor: 0 },
            );
        }
        self.request = Some(req);
        self.origin = Origin::Screen;
        self.screen = Screen::Working { request: req, progress: None };
        Action::Redraw { full: false }
    }

    fn notice(&mut self, title: &str, lines: Vec<String>, back: Screen) -> Action {
        self.screen = Screen::Notice { title: String::from(title), lines, back: Box::new(back) };
        Action::Redraw { full: false }
    }

    fn net_rows(&self) -> Vec<(NetRow, &'static str)> {
        let set = self.wifi.is_set();
        let mut v = alloc::vec![(NetRow::Wifi, "Wi-Fi")];
        if self.caps.clock {
            v.push((NetRow::SyncTime, "Set the clock now"));
        }
        v.push((NetRow::Check, "Check for updates"));
        if set && self.known_update().is_some() {
            v.push((NetRow::Install, "Install update"));
        }
        v.push((NetRow::Auto, "Updates"));
        if set {
            v.push((NetRow::Forget, "Forget network"));
        }
        v
    }

    fn hhmm(&self, utc: i64) -> String {
        let t = self.tz().local(utc);
        let mut s = String::new();
        if self.state.settings.clock_24h {
            let _ = write!(s, "{:02}:{:02}", t.hour, t.minute);
        } else {
            let h = match t.hour % 12 {
                0 => 12,
                h => h,
            };
            let _ = write!(s, "{}:{:02} {}", h, t.minute, if t.hour < 12 { "AM" } else { "PM" });
        }
        s
    }

    /// "22:42, Friday 30 October".
    fn when(&self, utc: i64) -> String {
        let t = self.tz().local(utc);
        let mut s = self.hhmm(utc);
        let _ = write!(s, ", {} {} {}", time::WEEKDAYS_EN[t.weekday as usize % 7], t.date.day, time::MONTHS_EN[(t.date.month as usize + 11) % 12]);
        s
    }

    fn ago(&self, then: i64) -> String {
        let mut s = String::new();
        match self.now {
            Some(now) if then > 0 && now >= then => {
                let m = (now - then) / 60;
                match m {
                    0 => s.push_str("just now"),
                    1..=59 => {
                        let _ = write!(s, "{m} min ago");
                    }
                    60..=2879 => {
                        let _ = write!(s, "{} h ago", m / 60);
                    }
                    _ => {
                        let _ = write!(s, "{} days ago", m / 1440);
                    }
                }
            }
            _ => s.push_str("never"),
        }
        s
    }

    // ------------------------------------------------------------ events

    /// Events on the screens of this module; `None` for other screens.
    pub(super) fn handle_extra(&mut self, ev: Event) -> Option<Action> {
        let screen = self.screen.clone();
        Some(match screen {
            Screen::ClockSettings { cursor } => self.handle_clock_settings(ev, cursor),
            Screen::Zones { cursor } => {
                let n = tzdb::ZONES.len() as u16 + 1;
                let a = self.handle_list(ev, cursor, n, |app, i| app.pick_zone(i), |c| Screen::Zones { cursor: c });
                if self.screen == Screen::Reading && a == (Action::Redraw { full: true }) {
                    // Back from the list goes to Clock & sleep, not the page.
                    self.screen = Screen::ClockSettings { cursor: 3 };
                    return Some(Action::Redraw { full: false });
                }
                a
            }
            Screen::Network { cursor } => self.handle_network(ev, cursor),
            Screen::WifiList { networks, cursor } => self.handle_wifi_list(ev, networks, cursor),
            Screen::Keyboard(kb) => self.handle_keyboard(ev, kb),
            // The platform is busy; input waits.
            Screen::Working { .. } => Action::None,
            Screen::Notice { back, .. } => match ev {
                Event::Tap { .. } | Event::Select | Event::Back | Event::Menu | Event::Next | Event::Prev => {
                    self.screen = *back;
                    Action::Redraw { full: false }
                }
                _ => Action::None,
            },
            Screen::Confirm { action, back, .. } => self.handle_confirm(ev, action, *back),
            Screen::ClockPreview => match ev {
                Event::Bookmark => Action::None,
                _ => {
                    self.screen = Screen::ClockSettings { cursor: 5 };
                    Action::Redraw { full: true }
                }
            },
            Screen::Progress { cursor } => self.handle_progress(ev, cursor),
            Screen::Goal { cursor } => self.handle_goal(ev, cursor),
            Screen::ProgressView { celebrate } => match ev {
                Event::Bookmark => Action::None,
                _ => {
                    self.screen = if celebrate { Screen::Reading } else { Screen::Progress { cursor: 0 } };
                    Action::Redraw { full: true }
                }
            },
            Screen::KhatamEnd { seed, step, preview } => self.handle_khatam_end(ev, seed, step, preview),
            Screen::GrayTest => match ev {
                Event::Bookmark => Action::None,
                _ => {
                    let cursor = self.settings_len().saturating_sub(1);
                    self.screen = Screen::Settings { cursor };
                    Action::Redraw { full: true }
                }
            },
            _ => return None,
        })
    }

    fn handle_clock_settings(&mut self, ev: Event, cursor: u8) -> Action {
        let n = CLOCK_ROWS.len() as u8;
        match ev {
            Event::Up | Event::Prev => {
                self.screen = Screen::ClockSettings { cursor: (cursor + n - 1) % n };
                Action::Redraw { full: false }
            }
            Event::Down | Event::Next => {
                self.screen = Screen::ClockSettings { cursor: (cursor + 1) % n };
                Action::Redraw { full: false }
            }
            Event::Tap { x, y } => match self.list_tap(cursor as u16, n as u16, x, y) {
                ListTap::Row(i) => {
                    self.screen = Screen::ClockSettings { cursor: i as u8 };
                    self.clock_activate(i as u8)
                }
                ListTap::Page(c) => {
                    self.screen = Screen::ClockSettings { cursor: c as u8 };
                    Action::Redraw { full: false }
                }
                ListTap::Title => self.back_to_menu(MenuId::Clock),
                ListTap::Empty => Action::None,
            },
            Event::Select => self.clock_activate(cursor),
            Event::Back | Event::Menu | Event::Swipe { .. } => self.back_to_menu(MenuId::Clock),
            _ => Action::None,
        }
    }

    /// Back to the menu with the cursor on `id`'s row (rows depend on
    /// the device: no RTC, no clock row).
    pub(super) fn back_to_menu(&mut self, id: MenuId) -> Action {
        // On the menu first: its rows (and so the places card) depend on
        // the screen.
        self.screen = Screen::Menu { cursor: 0 };
        let cursor = self.menu().iter().position(|(m, _)| *m == id).unwrap_or(0) as u8;
        self.screen = Screen::Menu { cursor };
        Action::Redraw { full: false }
    }

    /// Act on Clock & sleep row `row`: step a setting to its next value
    /// (saved), open the time zones, or show the clock.
    fn clock_activate(&mut self, row: u8) -> Action {
        let Some(&(id, _)) = CLOCK_ROWS.get(row as usize) else { return Action::None };
        let next_sleep = self.next_sleep_screen();
        let s = &mut self.state.settings;
        match id {
            ClockRow::SleepScreen => {
                s.sleep_screen = next_sleep;
                if s.sleep_screen == SleepScreen::Clock && self.now.is_none() {
                    let _ = self.notice(
                        "Clock",
                        alloc::vec![
                            String::from("The clock is not set yet, so the hadith shows while it sleeps."),
                            String::from("Connect to Wi-Fi in Wi-Fi & updates: the time is set from the internet."),
                        ],
                        Screen::ClockSettings { cursor: row },
                    );
                }
                Action::Save
            }
            ClockRow::Format => {
                s.clock_24h = !s.clock_24h;
                Action::Save
            }
            ClockRow::Digits => {
                s.arabic_digits = !s.arabic_digits;
                Action::Save
            }
            ClockRow::Hijri => {
                s.hijri_adjust = match s.hijri_adjust {
                    0 => 1,
                    1 => 2,
                    2 => -2,
                    -2 => -1,
                    _ => 0,
                };
                Action::Save
            }
            ClockRow::Zone => {
                let cur = if self.state.time.zone == ZONE_AUTO {
                    0
                } else {
                    tzdb::ZONES.iter().position(|z| z.id == self.state.time.zone).map(|i| i as u16 + 1).unwrap_or(0)
                };
                self.screen = Screen::Zones { cursor: cur };
                Action::Redraw { full: false }
            }
            ClockRow::Preview => match self.now {
                Some(_) => {
                    self.screen = Screen::ClockPreview;
                    Action::Redraw { full: true }
                }
                None => self.notice(
                    "Clock",
                    alloc::vec![String::from("The time is not set yet."), String::from("Connect to Wi-Fi in Wi-Fi & updates to set it.")],
                    Screen::ClockSettings { cursor: row },
                ),
            },
        }
    }

    /// Row 0 of the zone list is "automatic", then [`tzdb::ZONES`].
    fn pick_zone(&mut self, i: u16) -> Action {
        let t = &mut self.state.time;
        if i == 0 {
            t.zone = String::from(ZONE_AUTO);
            // Until the next sync, keep the rule of the zone the server last named.
            if let Some(z) = tzdb::find(&t.auto_zone) {
                t.posix = String::from(z.posix);
            }
        } else if let Some(z) = tzdb::ZONES.get(i as usize - 1) {
            t.zone = String::from(z.id);
            t.posix = String::from(z.posix);
        }
        self.screen = Screen::ClockSettings { cursor: 3 };
        Action::Save
    }

    fn handle_network(&mut self, ev: Event, cursor: u8) -> Action {
        let rows = self.net_rows();
        let n = rows.len() as u8;
        let cursor = cursor.min(n - 1);
        match ev {
            Event::Up | Event::Prev => {
                self.screen = Screen::Network { cursor: (cursor + n - 1) % n };
                Action::Redraw { full: false }
            }
            Event::Down | Event::Next => {
                self.screen = Screen::Network { cursor: (cursor + 1) % n };
                Action::Redraw { full: false }
            }
            Event::Tap { x, y } => match self.list_tap(cursor as u16, n as u16, x, y) {
                ListTap::Row(i) => {
                    self.screen = Screen::Network { cursor: i as u8 };
                    self.net_activate(rows[i as usize].0)
                }
                ListTap::Page(c) => {
                    self.screen = Screen::Network { cursor: c as u8 };
                    Action::Redraw { full: false }
                }
                ListTap::Title => self.back_to_menu(MenuId::Network),
                ListTap::Empty => Action::None,
            },
            Event::Select => self.net_activate(rows[cursor as usize].0),
            Event::Back | Event::Menu | Event::Swipe { .. } => self.back_to_menu(MenuId::Network),
            _ => Action::None,
        }
    }

    fn net_activate(&mut self, id: NetRow) -> Action {
        match id {
            NetRow::Wifi => self.busy(Request::Scan),
            NetRow::SyncTime => self.busy(Request::SyncTime),
            NetRow::Check => self.busy(Request::CheckUpdate),
            NetRow::Install => self.confirm_install(),
            NetRow::Auto => {
                self.state.settings.auto_update = !self.state.settings.auto_update;
                Action::Save
            }
            NetRow::Forget => {
                let mut title = String::from("Forget ");
                title.push_str(&self.wifi.ssid);
                title.push('?');
                self.screen = Screen::Confirm {
                    title,
                    lines: alloc::vec![String::from("The clock and updates need Wi-Fi; you can add a network again at any time.")],
                    action: Confirm::Forget,
                    back: Box::new(Screen::Network { cursor: 0 }),
                };
                Action::Redraw { full: false }
            }
        }
    }

    fn confirm_install(&mut self) -> Action {
        let Some((_, version)) = self.known_update() else { return Action::None };
        let mut title = String::from("Install ");
        title.push_str(version);
        title.push('?');
        let mut lines = Vec::new();
        if !self.state.time.update_notes.is_empty() {
            lines.push(self.state.time.update_notes.clone());
        }
        lines.push(String::from("The reader downloads the update, checks its signature and restarts into it. Keep it charged."));
        if self.caps.stock_slot {
            lines.push(String::from("This replaces the Xteink firmware kept in the second slot; the backup on your computer can restore it."));
        }
        self.screen = Screen::Confirm { title, lines, action: Confirm::Install, back: Box::new(Screen::Network { cursor: 0 }) };
        Action::Redraw { full: false }
    }

    /// A confirmation's answer: Select or the action button does `action`,
    /// Back or Cancel returns to `back`.
    fn handle_confirm(&mut self, ev: Event, action: Confirm, back: Screen) -> Action {
        let yes = match ev {
            Event::Select => Some(true),
            Event::Back | Event::Menu => Some(false),
            Event::Tap { x, y } => {
                let (no_r, yes_r) = self.confirm_buttons();
                if yes_r.contains(x as i32, y as i32) {
                    Some(true)
                } else if no_r.contains(x as i32, y as i32) {
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        };
        match yes {
            None => Action::None,
            Some(false) => {
                self.screen = back;
                Action::Redraw { full: false }
            }
            Some(true) => match action {
                Confirm::Install => self.busy(Request::Install),
                Confirm::Forget => {
                    self.wifi = WifiConfig::default();
                    self.wifi_dirty = true;
                    self.screen = Screen::Network { cursor: 0 };
                    Action::Save
                }
                Confirm::KhatamHere | Confirm::NewKhatam => self.confirm_khatam(action),
                Confirm::HifzReset(s, from) => self.confirm_hifz_reset(s, from),
            },
        }
    }

    fn handle_wifi_list(&mut self, ev: Event, networks: Vec<Network>, cursor: u16) -> Action {
        // The networks, then "Other network…" and "Scan again".
        let n = networks.len() as u16 + 2;
        let list = networks.clone();
        let a = self.handle_list(
            ev,
            cursor,
            n,
            move |app, i| {
                let i = i as usize;
                if i < list.len() {
                    let net = &list[i];
                    if net.secure {
                        let known = if app.wifi.ssid == net.ssid { app.wifi.password.clone() } else { String::new() };
                        app.screen = Screen::Keyboard(Keyboard::new(Purpose::Password { ssid: net.ssid.clone() }, known));
                        Action::Redraw { full: false }
                    } else {
                        app.pending_wifi = Some(WifiConfig { ssid: net.ssid.clone(), password: String::new() });
                        app.busy(Request::Join)
                    }
                } else if i == list.len() {
                    app.screen = Screen::Keyboard(Keyboard::new(Purpose::Ssid, String::new()));
                    Action::Redraw { full: false }
                } else {
                    app.busy(Request::Scan)
                }
            },
            move |c| Screen::WifiList { networks: networks.clone(), cursor: c },
        );
        if self.screen == Screen::Reading {
            // Back from the list lands on Wi-Fi & updates.
            self.screen = Screen::Network { cursor: 0 };
            return Action::Redraw { full: false };
        }
        a
    }

    /// The keyboard's box on this screen.
    fn keyboard_area(&self) -> Area {
        let c = self.ui_cfg();
        let (w, h) = (c.width as i32, c.height as i32);
        let x = c.margin_left as i32 + 4;
        let kw = w - x - c.margin_right as i32 - 4;
        let bottom = h - c.margin_bottom as i32 - 8;
        let kh = ((h as f32) * 0.46) as i32;
        Area { x, y: bottom - kh, w: kw, h: kh }
    }

    fn handle_keyboard(&mut self, ev: Event, mut kb: Keyboard) -> Action {
        let area = self.keyboard_area();
        if matches!(ev, Event::Next | Event::Prev | Event::Up | Event::Down | Event::Bookmark | Event::Select) {
            kb.nav = true;
        }
        let outcome = match ev {
            Event::Tap { x, y } => match kb.key_at(area, x as i32, y as i32) {
                Some((r, c, key)) => {
                    kb.row = r;
                    kb.col = c;
                    kb.press(key)
                }
                None if (y as i32) < self.ui_cfg().margin_top as i32 + (self.row_h() * 1.2) as i32 => return self.keyboard_back(&kb),
                None => return Action::None,
            },
            Event::Next => {
                kb.step(true);
                Outcome::Changed
            }
            Event::Prev => {
                kb.step(false);
                Outcome::Changed
            }
            Event::Down | Event::Bookmark => {
                kb.row_step(true);
                Outcome::Changed
            }
            Event::Up => {
                kb.row_step(false);
                Outcome::Changed
            }
            Event::Select => kb.press(kb.current()),
            Event::Back | Event::Menu => return self.keyboard_back(&kb),
            _ => return Action::None,
        };
        match outcome {
            Outcome::Changed => {
                self.screen = Screen::Keyboard(kb);
                Action::Redraw { full: false }
            }
            Outcome::Done(text) => match kb.purpose {
                Purpose::Ssid => {
                    self.screen = Screen::Keyboard(Keyboard::new(Purpose::Password { ssid: text }, String::new()));
                    Action::Redraw { full: false }
                }
                Purpose::Password { ssid } => {
                    self.pending_wifi = Some(WifiConfig { ssid, password: text });
                    self.busy(Request::Join)
                }
                Purpose::LearnerName => self.hifz_name_typed(&text),
                Purpose::Reward { at } => self.hifz_reward_typed(at, &text),
            },
        }
    }

    fn keyboard_back(&mut self, kb: &Keyboard) -> Action {
        self.screen = match kb.purpose {
            Purpose::Password { .. } | Purpose::Ssid => Screen::Network { cursor: 0 },
            Purpose::LearnerName | Purpose::Reward { .. } => Screen::HifzRewards { cursor: 0 },
        };
        Action::Redraw { full: false }
    }

    // ------------------------------------------------------------ replies

    /// The platform's answer to the last [`Request`].
    pub fn reply(&mut self, r: Reply) -> Action {
        if self.origin == Origin::Background {
            return self.reply_background(r);
        }
        let req = match &self.screen {
            Screen::Working { request, .. } => *request,
            // An answer nobody waits for (the screen moved on).
            _ => return Action::None,
        };
        match r {
            Reply::Progress { done, total } => {
                self.screen = Screen::Working { request: req, progress: Some((done, total)) };
                Action::Redraw { full: false }
            }
            Reply::Networks(list) => {
                self.screen = Screen::WifiList { networks: list, cursor: 0 };
                Action::Redraw { full: false }
            }
            Reply::Joined => {
                if let Some(w) = self.pending_wifi.take() {
                    if w != self.wifi {
                        self.wifi = w;
                        self.wifi_dirty = true;
                    }
                }
                // Set the clock while connected.
                self.request = Some(Request::SyncTime);
                self.screen = Screen::Working { request: Request::SyncTime, progress: None };
                Action::Save
            }
            Reply::Time { utc, zone } => {
                self.time_set(utc, zone);
                let mut first = String::from("Connected to ");
                first.push_str(&self.wifi.ssid);
                first.push('.');
                let mut second = String::from("The clock is set: ");
                second.push_str(&self.when(utc));
                second.push('.');
                let mut lines = alloc::vec![first, second];
                if self.state.time.zone == ZONE_AUTO && !self.state.time.auto_zone.is_empty() {
                    let mut z = String::from("Time zone (automatic): ");
                    z.push_str(&self.state.time.auto_zone);
                    lines.push(z);
                }
                let _ = self.notice("Wi-Fi", lines, Screen::Network { cursor: 0 });
                Action::Save
            }
            Reply::Update(info) => {
                self.update_found(&info);
                match info {
                    UpdateInfo::UpToDate => {
                        let mut l = String::from("Rahl is up to date (");
                        l.push_str(self.firmware.0);
                        l.push_str(").");
                        let _ = self.notice("Updates", alloc::vec![l], Screen::Network { cursor: 0 });
                    }
                    UpdateInfo::Available { .. } => {
                        let _ = self.confirm_install();
                    }
                    UpdateInfo::NeedsPack { version, min, max } => {
                        let mut l = String::from("Version ");
                        l.push_str(&version);
                        let _ = write!(l, " needs Quran pack version {min} to {max} on the card.");
                        let _ = self.notice(
                            "Updates",
                            alloc::vec![l, String::from("Copy the new pack to the card (make_sd.py), then update.")],
                            Screen::Network { cursor: 0 },
                        );
                    }
                }
                Action::Save
            }
            Reply::Failed(why) => {
                let (title, back) = match req {
                    Request::Scan => ("Wi-Fi", Screen::Network { cursor: 0 }),
                    Request::Join => {
                        // Back to the password, as typed, to fix it.
                        let back = match self.pending_wifi.take() {
                            Some(w) => {
                                let mut kb = Keyboard::new(Purpose::Password { ssid: w.ssid }, w.password);
                                kb.row = 4;
                                kb.col = 3;
                                Screen::Keyboard(kb)
                            }
                            None => Screen::Network { cursor: 0 },
                        };
                        ("Could not join", back)
                    }
                    Request::SyncTime => ("Clock not set", Screen::Network { cursor: 0 }),
                    Request::CheckUpdate => ("Update check failed", Screen::Network { cursor: 0 }),
                    Request::Install => ("Update not installed", Screen::Network { cursor: 0 }),
                };
                let mut lines = alloc::vec![why];
                if matches!(req, Request::SyncTime | Request::CheckUpdate | Request::Install) {
                    lines.push(String::from("Check that your Wi-Fi router is on and has internet access. Choose Wi-Fi to change networks, then try again."));
                    lines.push(String::from("You can keep reading offline."));
                }
                self.notice(title, lines, back)
            }
        }
    }

    fn time_set(&mut self, utc: i64, zone: Option<(String, String)>) {
        let t = &mut self.state.time;
        t.last_sync = utc;
        if let Some((id, posix)) = zone {
            // The firmware's own table wins for zones it knows: it is built
            // from a recent tz database and updated with the firmware, and
            // the server's copy may lag a rule change (Alberta's permanent
            // UTC-6 from 2026-11-01, say).
            let rule = tzdb::find(&id).map(|z| String::from(z.posix)).unwrap_or(posix);
            if Tz::parse(&rule).is_some() {
                t.auto_zone = id;
                if t.zone == ZONE_AUTO {
                    t.posix = rule;
                }
            }
        }
        self.now = Some(utc);
    }

    fn update_found(&mut self, info: &UpdateInfo) {
        let t = &mut self.state.time;
        t.last_check = self.now.unwrap_or(0);
        match info {
            UpdateInfo::Available { build, version, notes, .. } => {
                t.update_build = *build;
                t.update_version = version.clone();
                t.update_notes = notes.chars().take(160).collect();
            }
            _ => {
                t.update_build = 0;
                t.update_version.clear();
                t.update_notes.clear();
            }
        }
    }

    /// Upkeep answers: set the clock, then check for updates, then install
    /// when updates are automatic. Nothing shows; failures end the round.
    fn reply_background(&mut self, r: Reply) -> Action {
        match r {
            Reply::Time { utc, zone } => {
                self.time_set(utc, zone);
                self.request = Some(Request::CheckUpdate);
                Action::Save
            }
            Reply::Update(info) => {
                self.update_found(&info);
                // Never by itself into the stock firmware's slot: the
                // confirmation that says so is the user's to see.
                if self.state.settings.auto_update && !self.caps.stock_slot && matches!(info, UpdateInfo::Available { .. }) {
                    self.request = Some(Request::Install);
                } else {
                    self.origin = Origin::Screen;
                }
                Action::Save
            }
            Reply::Progress { .. } => Action::None,
            Reply::Joined | Reply::Networks(_) => Action::None,
            Reply::Failed(_) => {
                self.origin = Origin::Screen;
                Action::None
            }
        }
    }

    // ------------------------------------------------------------ drawing

    /// Cancel and confirm buttons of a [`Screen::Confirm`] card.
    fn confirm_buttons(&self) -> (clock::Rect, clock::Rect) {
        let c = self.ui_cfg();
        let (w, h) = (c.width as i32, c.height as i32);
        let bw = (w - c.margin_left as i32 - c.margin_right as i32) / 2 - 40;
        let bh = 64;
        let y = h - c.margin_bottom as i32 - bh - 40;
        let cx = w / 2;
        (clock::Rect { x: cx - 16 - bw, y, w: bw, h: bh }, clock::Rect { x: cx + 16, y, w: bw, h: bh })
    }

    /// Draw the screens of this module; false for other screens.
    pub(super) fn render_extra(&self, fonts: &dyn crate::fonts::FontSource, canvas: &mut Canvas, cache: &mut crate::cache::GlyphCache) -> bool {
        match &self.screen {
            Screen::ClockSettings { cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Clock & sleep");
                ui.page(*cursor as u16, CLOCK_ROWS.len() as u16);
                let s = &self.state.settings;
                let zone = self.zone_label();
                let hijri = match s.hijri_adjust {
                    0 => "calculated",
                    1 => "+1 day",
                    2 => "+2 days",
                    -1 => "-1 day",
                    _ => "-2 days",
                };
                for (i, (id, label)) in CLOCK_ROWS.iter().enumerate() {
                    ui.preference_outline(i as u16, i as u8 == *cursor);
                    let value = match id {
                        ClockRow::SleepScreen => self.sleep_screen_label(),
                        ClockRow::Format => {
                            if s.clock_24h {
                                "24-hour"
                            } else {
                                "12-hour"
                            }
                        }
                        ClockRow::Digits => {
                            if s.arabic_digits {
                                "arabic"
                            } else {
                                "western"
                            }
                        }
                        ClockRow::Zone => zone.as_str(),
                        ClockRow::Hijri => hijri,
                        ClockRow::Preview => "",
                    };
                    ui.preference_row(i as u16, label, value);
                }
                let status = match self.now {
                    Some(now) => {
                        let mut l = String::from("Now ");
                        l.push_str(&self.when(now));
                        l.push('.');
                        l
                    }
                    None => String::from("The time is not set: connect to Wi-Fi in Wi-Fi & updates."),
                };
                let mut sync = String::from("Clock set from the internet: ");
                sync.push_str(&self.ago(self.state.time.last_sync));
                sync.push('.');
                if self.sideways().is_some() {
                    ui.notes(CLOCK_ROWS.len() as u16, &[status.as_str()]);
                } else {
                    ui.notes(CLOCK_ROWS.len() as u16, &[status.as_str(), sync.as_str()]);
                }
            }
            Screen::Zones { cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Time zone");
                let rows = self.rows();
                let first = cursor - cursor % rows;
                let n = tzdb::ZONES.len() as u16 + 1;
                for r in 0..rows {
                    let i = first + r;
                    if i >= n {
                        break;
                    }
                    ui.row(r, i == *cursor);
                    if i == 0 {
                        let mut v = String::from("from the internet");
                        if !self.state.time.auto_zone.is_empty() {
                            v = self.state.time.auto_zone.rsplit('/').next().unwrap_or("").replace('_', " ");
                        }
                        ui.small_row(r, "Automatic", &v);
                    } else {
                        let z = &tzdb::ZONES[i as usize - 1];
                        // The list is sorted by standard time, so show that offset
                        // (summer time would put rows out of order).
                        let off = Tz::parse(z.posix).map(|t| t.std_offset()).unwrap_or(0);
                        let mut v = String::from("UTC");
                        let (sign, a) = if off < 0 { ('-', -off) } else { ('+', off) };
                        let _ = write!(v, "{sign}{:02}:{:02}", a / 3600, a / 60 % 60);
                        ui.small_row(r, z.label, &v);
                    }
                }
                ui.footer(first, n);
            }
            Screen::Network { cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Wi-Fi & updates");
                let rows = self.net_rows();
                ui.page(*cursor as u16, rows.len() as u16);
                for (i, (id, label)) in rows.iter().enumerate() {
                    ui.preference_outline(i as u16, i as u8 == *cursor);
                    let value: String = match id {
                        NetRow::Wifi => {
                            if self.wifi.is_set() {
                                alloc::format!("Saved: {}", self.wifi.ssid)
                            } else {
                                String::from("Choose a network")
                            }
                        }
                        NetRow::Install => String::from(self.known_update().map(|u| u.1).unwrap_or("")),
                        NetRow::Auto => String::from(if self.state.settings.auto_update { "automatic" } else { "ask first" }),
                        NetRow::Check if self.caps.usb_update => String::from("By USB cable"),
                        NetRow::Check | NetRow::SyncTime if !self.wifi.is_set() => String::from("Wi-Fi required"),
                        NetRow::Check => String::from("Look for a newer version"),
                        NetRow::SyncTime => String::from("Use internet time"),
                        NetRow::Forget => String::from("Remove saved Wi-Fi"),
                    };
                    ui.preference_row(i as u16, label, &value);
                }
                let mut v = String::from("This is Rahl ");
                v.push_str(self.firmware.0);
                let _ = write!(v, " (build {}).", self.firmware.1);
                let mut l = String::from("Clock set: ");
                l.push_str(&self.ago(self.state.time.last_sync));
                l.push_str(". Updates checked: ");
                l.push_str(&self.ago(self.state.time.last_check));
                l.push('.');
                let mut notes: Vec<&str> = alloc::vec![v.as_str(), l.as_str()];
                notes.push(if self.wifi.is_set() {
                    "Wi-Fi stays off. Once a day, while the reader sleeps, it comes on for a few seconds to set the clock and check for updates."
                } else {
                    "Wi-Fi is switched on only to set the clock and fetch updates, then off again."
                });
                if self.sideways().is_some() {
                    ui.notes(rows.len() as u16, &[v.as_str(), "Wi-Fi connects only when needed."]);
                } else {
                    ui.notes(rows.len() as u16, &notes);
                }
            }
            Screen::WifiList { networks, cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Choose a network");
                let rows = self.rows();
                let n = networks.len() as u16 + 2;
                let first = cursor - cursor % rows;
                for r in 0..rows {
                    let i = first + r;
                    if i >= n {
                        break;
                    }
                    ui.row(r, i == *cursor);
                    if (i as usize) < networks.len() {
                        ui.network_row(r, &networks[i as usize], networks[i as usize].ssid == self.wifi.ssid);
                    } else if i as usize == networks.len() {
                        ui.label_row(r, if networks.is_empty() { "No networks: other..." } else { "Other network..." }, None);
                    } else {
                        ui.label_row(r, "Scan again", None);
                    }
                }
                ui.footer(first, n);
            }
            Screen::Keyboard(kb) => {
                let area = self.keyboard_area();
                let c = self.ui_cfg();
                let (title, prompt) = match &kb.purpose {
                    Purpose::Ssid => (String::from("Network name"), String::from("Type the name of the hidden network:")),
                    Purpose::Password { ssid } => {
                        let mut p = String::from("Password for ");
                        p.push_str(ssid);
                        p.push(':');
                        (String::from("Wi-Fi password"), p)
                    }
                    Purpose::LearnerName => (String::from("Learner's name"), String::from("The name on the celebration screen:")),
                    Purpose::Reward { at } => {
                        let mut p = String::from("The reward at ");
                        let _ = write!(p, "{at} memorized:");
                        (String::from("Reward"), p)
                    }
                };
                Ui::new(self, fonts, canvas, cache).title(&title);
                let x = c.margin_left as i32 + 8;
                let w = c.width as i32 - c.margin_left as i32 - c.margin_right as i32 - 16;
                let top = area.y - 150;
                uifont::draw_text(canvas, &prompt, x, top, 2, 255);
                canvas.stroke_rounded_rect(x, top + 30, w, 60, 8, 2, 255);
                // As many trailing characters as fit the box.
                let mut max = kb.text_len().max(4);
                let mut shown = kb.shown_text(max);
                while max > 4 && uifont::text_width(&shown, UI_ZOOM) as i32 > w - 30 {
                    max -= 1;
                    shown = kb.shown_text(max);
                }
                uifont::draw_text(canvas, &shown, x + 12, top + 30 + 30 - 10, UI_ZOOM, 255);
                // A caret after the text.
                let cx = x + 12 + uifont::text_width(&shown, UI_ZOOM) as i32 + 2;
                canvas.fill_rect(cx, top + 30 + 14, 3, 32, 255);
                kb.draw(canvas, area, self.caps.buttons_only || kb.nav);
            }
            Screen::Working { request, progress } => {
                let target = self.join_target().ssid.clone();
                let (title, line) = match request {
                    Request::Scan => ("Wi-Fi", String::from("Looking for networks...")),
                    Request::Join => {
                        let mut l = String::from("Joining ");
                        l.push_str(&target);
                        l.push_str("...");
                        ("Wi-Fi", l)
                    }
                    Request::SyncTime => ("Clock", String::from("Setting the clock from the internet...")),
                    Request::CheckUpdate => ("Updates", String::from("Checking for a new version...")),
                    Request::Install => ("Updating", String::from("Downloading and checking the update. Keep the reader on.")),
                };
                let lines = [line];
                let (_, y) = self.card(canvas, title, &lines);
                if let Some((done, total)) = progress {
                    let c = self.ui_cfg();
                    let x = c.margin_left as i32 + 40;
                    let w = c.width as i32 - c.margin_left as i32 - c.margin_right as i32 - 80;
                    let frac = if *total > 0 { (*done as f32 / *total as f32).min(1.0) } else { 0.0 };
                    canvas.stroke_rect(x, y + 20, w, 24, 2, 255);
                    canvas.fill_rect(x + 4, y + 24, ((w - 8) as f32 * frac) as i32, 16, 255);
                    let mut pct = String::new();
                    let _ = write!(pct, "{}%  ({} of {} KB)", (frac * 100.0) as u32, done / 1024, total / 1024);
                    uifont::draw_text_centered(canvas, &pct, c.width as i32 / 2, y + 60, 2, 255);
                }
            }
            Screen::Notice { title, lines, .. } => {
                let (_, y) = self.card(canvas, title, lines);
                uifont::draw_text_centered(canvas, if self.caps.buttons_only { "Press Select to continue" } else { "Tap to continue" }, self.ui_cfg().width as i32 / 2, y + 30, 2, 160);
            }
            Screen::Confirm { title, lines, action, .. } => {
                self.card(canvas, title, lines);
                let (no, yes) = self.confirm_buttons();
                let label = match action {
                    Confirm::Install => "Install",
                    Confirm::Forget => "Forget",
                    Confirm::KhatamHere => "Continue",
                    Confirm::NewKhatam => "Start",
                    Confirm::HifzReset(..) => "Start over",
                };
                for (r, l, fill) in [(no, "Cancel", false), (yes, label, true)] {
                    if fill {
                        canvas.fill_rect(r.x, r.y, r.w, r.h, 255);
                    } else {
                        canvas.stroke_rounded_rect(r.x, r.y, r.w, r.h, 10, 2, 255);
                    }
                    uifont::draw_text_centered(canvas, l, r.x + r.w / 2, r.y + r.h / 2 - 10, UI_ZOOM, if fill { 0 } else { 255 });
                }
            }
            Screen::ClockPreview => {
                if let (Some(a), Some(now)) = (clock::assets::embedded(), self.now) {
                    let l = self.clock_layout();
                    clock::draw(canvas, &a, &self.clock_face(now, self.battery), &l);
                }
            }
            Screen::GrayTest => self.draw_gray_test(canvas),
            _ => return false,
        }
        true
    }

    /// The gray test (drawn in exact tones, see [`App::raw_tones`]): the
    /// four tones as large patches to photograph, then each gray beside a
    /// ladder of black-and-white dither of known ink, to match by eye.
    fn draw_gray_test(&self, canvas: &mut Canvas) {
        use crate::output::{RAW_DARK, RAW_LIGHT};
        let c = self.ui_cfg();
        let (left, right) = (c.margin_left as i32 + 4, c.width as i32 - c.margin_right as i32 - 4);
        let w = right - left;
        let mut y = c.margin_top as i32 + 8;
        uifont::draw_text_centered(canvas, "Gray test", (left + right) / 2, y, UI_ZOOM, 255);
        y += 7 * UI_ZOOM as i32 + 12;
        // Four patches: white (framed), light, dark, black.
        // Height left for the patches and both ladders: under the patches
        // their labels (32), the ladder heading (22) and the note (30).
        let rungs = 10;
        let room = c.height as i32 - c.margin_bottom as i32 - y - 32 - 22 - 30;
        // Square patches as wide as a quarter of the screen, shorter when the
        // ladders would not fit otherwise (sideways); rungs 20 to 44 px.
        let pw = (w - 3 * 8) / 4;
        let ph = pw.min(room - rungs * 20).max(24);
        let rung_h = ((room - ph) / rungs).clamp(20, 44);
        for (i, (cov, name)) in [(0u8, "white"), (RAW_LIGHT, "light"), (RAW_DARK, "dark"), (255, "black")].into_iter().enumerate() {
            let x = left + i as i32 * (pw + 8);
            canvas.stroke_rect(x, y, pw, ph, 1, 255);
            canvas.fill_rect(x + 1, y + 1, pw - 2, ph - 2, cov);
            uifont::draw_text_centered(canvas, name, x + pw / 2, y + ph + 4, 2, 255);
        }
        y += ph + 4 + 14 + 14;
        // Two ladders: the gray on the left of each rung, dither of `pct`
        // ink on the right. The number where the halves look the same is
        // the gray's ink. Ranges cover the X4 Pro's measured 81 / 93 %.
        let col_w = (w - 12) / 2;
        for (col, (cov, name, first)) in [(RAW_LIGHT, "light", 40u32), (RAW_DARK, "dark", 55)].into_iter().enumerate() {
            let x0 = left + col as i32 * (col_w + 12);
            uifont::draw_text(canvas, name, x0, y, 2, 255);
            let label_w = 34;
            let half = (col_w - label_w) / 2;
            for r in 0..rungs {
                let pct = first + 5 * r as u32;
                let ry = y + 22 + r * rung_h;
                let mut num = String::new();
                let _ = write!(num, "{pct}");
                uifont::draw_text(canvas, &num, x0, ry + (rung_h - 14) / 2 - 2, 2, 255);
                let (gx, dx) = (x0 + label_w, x0 + label_w + half);
                canvas.fill_rect(gx, ry, half, rung_h - 4, cov);
                for py in ry..ry + rung_h - 4 {
                    for px in dx..dx + half {
                        if bayer8(px, py) < pct * 64 / 100 {
                            canvas.blend(px, py, 255);
                        }
                    }
                }
            }
        }
        let note = if self.caps.buttons_only { "Where do both halves match? Any button: back." } else { "Where do both halves match? Tap: back." };
        uifont::draw_text_centered(canvas, note, (left + right) / 2, y + 22 + rungs * rung_h + 8, 2, 255);
    }

    /// A message card: title, rule, word-wrapped lines, centred on the
    /// portrait screen. Returns (top, bottom) of the text block.
    fn card(&self, canvas: &mut Canvas, title: &str, lines: &[String]) -> (i32, i32) {
        let c = self.ui_cfg();
        let (w, h) = (c.width as i32, c.height as i32);
        let (x0, y0) = (c.margin_left as i32 + 8, c.margin_top as i32 + 8);
        let (cw, ch) = (w - c.margin_left as i32 - c.margin_right as i32 - 16, h - c.margin_top as i32 - c.margin_bottom as i32 - 16);
        let (tz, bz) = (UI_ZOOM, 2u32);
        let pad = 28;
        let mut wrapped: Vec<String> = Vec::new();
        for l in lines {
            let mut line = String::new();
            for word in l.split(' ').filter(|w| !w.is_empty()) {
                let mut cand = line.clone();
                if !cand.is_empty() {
                    cand.push(' ');
                }
                cand.push_str(word);
                if uifont::text_width(&cand, bz) as i32 <= cw - 2 * pad || line.is_empty() {
                    line = cand;
                } else {
                    wrapped.push(core::mem::take(&mut line));
                    line = String::from(word);
                }
            }
            if !line.is_empty() {
                wrapped.push(line);
            }
            wrapped.push(String::new());
        }
        wrapped.pop();
        let (tlh, blh) = (7 * tz as i32 + 12, 7 * bz as i32 + 9);
        let block = tlh + 16 + wrapped.len() as i32 * blh;
        let mut y = y0 + (ch - block) / 3;
        canvas.stroke_rounded_rect(x0, y0, cw, ch, 12, 2, 255);
        canvas.stroke_rounded_rect(x0 + 6, y0 + 6, cw - 12, ch - 12, 8, 1, 255);
        let top = y;
        uifont::draw_text_centered(canvas, title, w / 2, y, tz, 255);
        y += tlh;
        let rule = (uifont::text_width(title, tz) as i32 + 40).min(cw - 2 * pad);
        canvas.fill_rect(w / 2 - rule / 2, y, rule, 2, 255);
        y += 16;
        for l in &wrapped {
            uifont::draw_text_centered(canvas, l, w / 2, y, bz, 255);
            y += blh;
        }
        (top, y)
    }
}

impl Ui<'_> {
    /// Paragraphs of small text from the top of row `r` down (not
    /// selectable), word-wrapped to the list's width.
    pub(super) fn notes(&mut self, r: u16, texts: &[&str]) {
        // Paged: the notes only where the last page has room, over the footer.
        let mut limit = i32::MAX;
        if self.paged() {
            let (len, first) = (self.len, self.first);
            self.footer(first, len);
            if self.hidden(r) {
                return;
            }
            limit = self.screen_rect(self.app.rows()).1 - 4;
        }
        let (x, y0, w, _) = self.row_rect(r);
        let small = UI_ZOOM - 1;
        let room = w - 28;
        let line_h = 7 * small as i32 + 6;
        let mut y = y0 + 4;
        for text in texts {
            let mut line = String::new();
            for word in text.split(' ').filter(|w| !w.is_empty()) {
                if !line.is_empty() && uifont::text_width(&line, small) + uifont::text_width(" ", small) + uifont::text_width(word, small) > room as u32 {
                    if y + line_h > limit {
                        return;
                    }
                    uifont::draw_text(self.canvas, &line, x + 14, y, small, 200);
                    y += line_h;
                    line.clear();
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
            if !line.is_empty() {
                if y + line_h > limit {
                    return;
                }
                uifont::draw_text(self.canvas, &line, x + 14, y, small, 200);
                y += line_h;
            }
            y += line_h / 2;
        }
    }

    /// A list row in the small size: label on the left, value on the right
    /// (the time-zone list, whose city names are long).
    fn small_row(&mut self, r: u16, label: &str, value: &str) {
        let (x, y, w, h) = self.row_rect(r);
        let small = UI_ZOOM - 1;
        let ty = y + h / 2 - (7 * small as i32) / 2;
        let vw = uifont::text_width(value, small) as i32;
        let shown = uifont::fit(label, small, w - 28 - vw - 12);
        uifont::draw_text(self.canvas, &shown, x + 14, ty, small, 255);
        uifont::draw_text(self.canvas, value, x + w - 14 - vw, ty, small, 255);
    }

    /// A network: name, lock when secured, signal bars; a mark on the
    /// saved one.
    fn network_row(&mut self, r: u16, n: &Network, saved: bool) {
        let (x, y, w, h) = self.row_rect(r);
        let ty = y + h / 2 - (7 * UI_ZOOM as i32) / 2;
        let mut name: String = n.ssid.chars().take(16).collect();
        if saved {
            name.push_str(" *");
        }
        uifont::draw_text(self.canvas, &name, x + 14, ty, UI_ZOOM, 255);
        // Bars, right-aligned, rising.
        let bars = n.bars() as i32;
        let bx = x + w - 14 - 4 * 9;
        let base = y + h / 2 + 10;
        for i in 0..4 {
            let bh = 6 + i * 5;
            if i < bars {
                self.canvas.fill_rect(bx + i * 9, base - bh, 6, bh, 255);
            } else {
                self.canvas.stroke_rect(bx + i * 9, base - bh, 6, bh, 1, 160);
            }
        }
        if n.secure {
            // A small padlock left of the bars.
            let lx = bx - 26;
            self.canvas.stroke_rounded_rect(lx + 3, base - 22, 10, 12, 5, 2, 255);
            self.canvas.fill_rect(lx, base - 13, 16, 13, 255);
        }
    }
}

/// Paging helper re-exported for the list screens here.
#[allow(dead_code)]
fn page_of(cursor: u16, len: u16, forward: bool, rows: u16) -> u16 {
    list_page(cursor, len, forward, rows)
}

/// 8×8 ordered-dither threshold (0..64) at a pixel: a pixel is inked when
/// its threshold is below `ink% * 64 / 100`, spreading the dots evenly.
fn bayer8(x: i32, y: i32) -> u32 {
    const M: [[u8; 8]; 8] = [
        [0, 32, 8, 40, 2, 34, 10, 42],
        [48, 16, 56, 24, 50, 18, 58, 26],
        [12, 44, 4, 36, 14, 46, 6, 38],
        [60, 28, 52, 20, 62, 30, 54, 22],
        [3, 35, 11, 43, 1, 33, 9, 41],
        [51, 19, 59, 27, 49, 17, 57, 25],
        [15, 47, 7, 39, 13, 45, 5, 37],
        [63, 31, 55, 23, 61, 29, 53, 21],
    ];
    M[y.rem_euclid(8) as usize][x.rem_euclid(8) as usize] as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Persisted;

    fn app() -> App {
        let mut a = App::new(Persisted::default());
        a.caps.wifi = true;
        a.caps.clock = true;
        a.firmware = ("0.2.10", 10);
        a
    }

    fn press(a: &mut App, ev: Event) -> Action {
        a.handle_extra(ev).unwrap_or(Action::None)
    }

    #[test]
    fn online_actions_without_wifi_do_not_start_network_work() {
        for request in [Request::SyncTime, Request::CheckUpdate, Request::Install] {
            let mut a = app();
            a.busy(request);
            assert_eq!(a.take_request(), None);
            assert!(matches!(&a.screen, Screen::Notice { title, .. } if title == "Connect to Wi-Fi"));
            press(&mut a, Event::Select);
            assert_eq!(a.screen, Screen::Network { cursor: 0 });
            press(&mut a, Event::Select);
            assert_eq!(a.take_request(), Some(Request::Scan));
        }
    }

    #[test]
    fn usb_only_reader_says_so_with_wifi_or_without() {
        for ssid in ["", "Home"] {
            let mut a = app();
            a.caps.usb_update = true;
            a.wifi.ssid = String::from(ssid);
            a.net_activate(NetRow::Check);
            assert_eq!(a.take_request(), None);
            assert!(matches!(&a.screen, Screen::Notice { title, .. } if title == "Updates come by cable"));
        }
    }

    #[test]
    fn saved_wifi_can_reconnect_and_failed_checks_can_be_retried() {
        let mut a = app();
        a.wifi = WifiConfig { ssid: String::from("Home"), password: String::from("password") };
        a.busy(Request::CheckUpdate);
        assert_eq!(a.take_request(), Some(Request::CheckUpdate));
        a.reply(Reply::Failed(String::from("Home is not in reach.")));
        let Screen::Notice { lines, .. } = &a.screen else { panic!("expected recovery notice") };
        assert!(lines.iter().any(|l| l.contains("change networks")));
        assert_eq!(a.wifi.ssid, "Home");
        press(&mut a, Event::Select);
        a.net_activate(NetRow::Check);
        assert_eq!(a.take_request(), Some(Request::CheckUpdate));
    }

    #[test]
    fn back_lands_on_the_screens_own_menu_row() {
        // With and without an RTC (no RTC: no "Clock & sleep" row).
        for clock in [true, false] {
            let mut a = app();
            a.caps.clock = clock;
            a.screen = Screen::Network { cursor: 0 };
            press(&mut a, Event::Back);
            let Screen::Menu { cursor } = a.screen else { panic!("not the menu") };
            assert_eq!(a.menu()[cursor as usize].0, MenuId::Network, "clock {clock}");
        }
        let mut a = app();
        a.screen = Screen::ClockSettings { cursor: 0 };
        press(&mut a, Event::Back);
        let Screen::Menu { cursor } = a.screen else { panic!("not the menu") };
        assert_eq!(a.menu()[cursor as usize].0, MenuId::Clock);
    }

    #[test]
    fn joining_a_network_sets_the_clock_and_saves_the_network() {
        let mut a = app();
        a.screen = Screen::Network { cursor: 0 };
        // Wi-Fi row → scan.
        press(&mut a, Event::Select);
        assert_eq!(a.take_request(), Some(Request::Scan));
        assert!(matches!(a.screen, Screen::Working { request: Request::Scan, .. }));
        let nets = super::super::parse_networks("-50\t1\tHome\n-70\t0\tCafe\n");
        a.reply(Reply::Networks(nets));
        assert!(matches!(a.screen, Screen::WifiList { .. }));
        // Home is secured: the keyboard asks for its password.
        press(&mut a, Event::Select);
        let Screen::Keyboard(kb) = a.screen.clone() else { panic!("keyboard expected, got {:?}", a.screen) };
        assert_eq!(kb.purpose, Purpose::Password { ssid: "Home".into() });
        for ch in "salaam123".chars() {
            let mut kb2 = match a.screen.clone() {
                Screen::Keyboard(k) => k,
                _ => unreachable!(),
            };
            kb2.press(super::super::keyboard::Key::Char(ch));
            a.screen = Screen::Keyboard(kb2);
        }
        let Screen::Keyboard(mut kb) = a.screen.clone() else { unreachable!() };
        kb.row = 4;
        kb.col = 3; // Join
        a.screen = Screen::Keyboard(kb);
        press(&mut a, Event::Select);
        assert_eq!(a.take_request(), Some(Request::Join));
        assert_eq!(a.join_target().ssid, "Home");
        assert!(!a.wifi.is_set(), "nothing is saved until the join works");
        // Joined → the clock is set next, still on the working screen.
        assert_eq!(a.reply(Reply::Joined), Action::Save);
        assert!(a.take_wifi_dirty());
        assert_eq!(a.wifi, WifiConfig { ssid: "Home".into(), password: "salaam123".into() });
        assert_eq!(a.take_request(), Some(Request::SyncTime));
        let utc = 1_793_404_800; // 2026-10-31 00:00 UTC
        a.reply(Reply::Time { utc, zone: Some(("America/Edmonton".into(), "MST7MDT,M3.2.0,M11.1.0".into())) });
        assert_eq!(a.now, Some(utc));
        assert_eq!(a.state.time.last_sync, utc);
        assert_eq!(a.state.time.auto_zone, "America/Edmonton");
        // The firmware's own rule wins over the server's (Alberta: CST6).
        assert_eq!(a.state.time.posix, tzdb::find("America/Edmonton").unwrap().posix);
        let Screen::Notice { lines, .. } = &a.screen else { panic!("notice expected") };
        assert!(lines[0].contains("Home"));
        press(&mut a, Event::Tap { x: 10, y: 10 });
        assert_eq!(a.screen, Screen::Network { cursor: 0 });
    }

    #[test]
    fn a_wrong_password_goes_back_to_the_keyboard_with_the_text() {
        let mut a = app();
        a.pending_wifi = Some(WifiConfig { ssid: "Home".into(), password: "wrong".into() });
        a.busy(Request::Join);
        assert_eq!(a.take_request(), Some(Request::Join));
        a.reply(Reply::Failed("Home did not accept the password.".into()));
        let Screen::Notice { back, .. } = a.screen.clone() else { panic!() };
        let Screen::Keyboard(kb) = *back else { panic!("back to the keyboard") };
        assert_eq!(kb.text, "wrong");
        assert!(!a.wifi.is_set());
    }

    #[test]
    fn update_found_asks_then_installs() {
        let mut a = app();
        a.wifi = WifiConfig { ssid: "Home".into(), password: "x".into() };
        a.screen = Screen::Network { cursor: 0 };
        let rows = a.net_rows();
        let check = rows.iter().position(|r| r.0 == NetRow::Check).unwrap() as u8;
        a.screen = Screen::Network { cursor: check };
        press(&mut a, Event::Select);
        assert_eq!(a.take_request(), Some(Request::CheckUpdate));
        a.reply(Reply::Update(UpdateInfo::Available { build: 12, version: "0.2.12".into(), size: 900_000, notes: "Clock".into() }));
        assert_eq!(a.known_update(), Some((12, "0.2.12")));
        assert!(matches!(a.screen, Screen::Confirm { action: Confirm::Install, .. }));
        press(&mut a, Event::Select);
        assert_eq!(a.take_request(), Some(Request::Install));
        a.reply(Reply::Progress { done: 300_000, total: 900_000 });
        assert!(matches!(a.screen, Screen::Working { progress: Some((300_000, 900_000)), .. }));
        a.reply(Reply::Failed("Download interrupted.".into()));
        assert!(matches!(a.screen, Screen::Notice { .. }));
        // An older or equal build is not an update.
        a.reply(Reply::Update(UpdateInfo::UpToDate));
        a.state.time.update_build = 10;
        assert_eq!(a.known_update(), None);
    }

    #[test]
    fn daily_upkeep_runs_without_screens() {
        let mut a = app();
        a.wifi = WifiConfig { ssid: "Home".into(), password: "x".into() };
        a.state.settings.auto_update = true;
        assert!(a.upkeep_due(1_793_404_800));
        a.start_upkeep();
        assert_eq!(a.take_request(), Some(Request::SyncTime));
        a.reply(Reply::Time { utc: 1_793_404_800, zone: None });
        assert_eq!(a.screen, Screen::Reading, "the screen never changes");
        assert!(!a.upkeep_due(1_793_404_800 + 3600));
        assert_eq!(a.take_request(), Some(Request::CheckUpdate));
        a.reply(Reply::Update(UpdateInfo::Available { build: 11, version: "0.2.11".into(), size: 1, notes: String::new() }));
        assert_eq!(a.take_request(), Some(Request::Install), "automatic updates install");
        a.reply(Reply::Failed("no".into()));
        assert_eq!(a.screen, Screen::Reading);
        assert_eq!(a.take_request(), None);
        // With "ask first" the round ends at the check.
        let mut b = app();
        b.wifi = a.wifi.clone();
        b.start_upkeep();
        b.take_request();
        b.reply(Reply::Time { utc: 1_793_404_800, zone: None });
        b.take_request();
        b.reply(Reply::Update(UpdateInfo::Available { build: 11, version: "0.2.11".into(), size: 1, notes: String::new() }));
        assert_eq!(b.take_request(), None);
        assert_eq!(b.known_update(), Some((11, "0.2.11")));
        // Automatic, but the install would replace the stock firmware: that
        // one is confirmed by hand.
        let mut c = app();
        c.wifi = a.wifi.clone();
        c.caps.stock_slot = true;
        c.state.settings.auto_update = true;
        c.start_upkeep();
        c.take_request();
        c.reply(Reply::Time { utc: 1_793_404_800, zone: None });
        c.take_request();
        c.reply(Reply::Update(UpdateInfo::Available { build: 11, version: "0.2.11".into(), size: 1, notes: String::new() }));
        assert_eq!(c.take_request(), None);
        assert_eq!(c.known_update(), Some((11, "0.2.11")));
    }

    #[test]
    fn upkeep_waits_a_day_and_retries_after_six_hours() {
        let t0 = 1_793_404_800;
        let mut a = app();
        assert_eq!(a.upkeep_at(t0), None, "no network, no upkeep");
        a.wifi = WifiConfig { ssid: "Home".into(), password: "x".into() };
        // Never set: due at once.
        assert!(a.upkeep_at(t0).unwrap() <= t0);
        // Set: the next one a day later.
        a.now = Some(t0);
        a.start_upkeep();
        assert_eq!(a.state.time.last_try, t0);
        assert_eq!(a.take_request(), Some(Request::SyncTime));
        a.reply(Reply::Time { utc: t0, zone: None });
        assert_eq!(a.upkeep_at(t0), Some(t0 + UPKEEP_EVERY_S));
        assert!(!a.upkeep_due(t0 + 19 * 3600));
        assert!(a.upkeep_due(t0 + 20 * 3600));
        // A try that fails (no network in reach) waits six hours, before
        // sleeping and for the timer alike.
        let t1 = t0 + 2 * UPKEEP_EVERY_S;
        a.now = Some(t1);
        a.start_upkeep();
        a.take_request();
        a.reply(Reply::Failed("Home is not in reach.".into()));
        assert_eq!(a.state.time.last_sync, t0);
        assert!(!a.upkeep_due(t1 + 3600));
        assert!(a.upkeep_due(t1 + UPKEEP_RETRY_S));
        assert_eq!(a.upkeep_at(t1), Some(t1 + UPKEEP_RETRY_S));
        // The try survives a restart.
        let back = Persisted::from_text(&a.state.to_text());
        assert_eq!(back.time.last_try, t1);
        // Stamps from a clock that ran ahead do not hold the upkeep off.
        let mut b = app();
        b.wifi = a.wifi.clone();
        b.state.time.last_sync = t0 + 10 * UPKEEP_EVERY_S;
        b.state.time.last_try = t0 + 10 * UPKEEP_EVERY_S;
        assert!(b.upkeep_due(t0));
        assert!(b.upkeep_at(t0).unwrap() <= t0);
    }

    /// Sideways, Clock & sleep and Wi-Fi & updates keep finger-sized rows,
    /// and a tap still lands on the row under it.
    #[test]
    fn sideways_clock_and_network_rows_are_tall() {
        let mut a = app();
        a.caps.sideways = true;
        a.state.settings.sideways = crate::app::Sideways::Left;
        for screen in [Screen::ClockSettings { cursor: 0 }, Screen::Network { cursor: 0 }] {
            a.screen = screen;
            assert!(a.row_h() >= crate::app::MIN_ROW_H, "{:?} row {}", a.screen, a.row_h());
        }
        a.screen = Screen::ClockSettings { cursor: 0 };
        let y = (a.ui_cfg().margin_top as f32 + a.row_h() * 2.7) as u16; // row 1: the clock format
        let before = a.state.settings.clock_24h;
        press(&mut a, Event::Tap { x: 100, y });
        assert_eq!((a.screen.clone(), a.state.settings.clock_24h), (Screen::ClockSettings { cursor: 1 }, !before));
    }

    #[test]
    fn clock_settings_cycle_and_persist() {
        let mut a = app();
        a.screen = Screen::ClockSettings { cursor: 0 };
        a.now = Some(1_793_404_800);
        press(&mut a, Event::Select);
        assert_eq!(a.state.settings.sleep_screen, SleepScreen::Clock);
        assert!(a.sleep_clock());
        a.screen = Screen::ClockSettings { cursor: 4 };
        for want in [1, 2, -2, -1, 0] {
            press(&mut a, Event::Select);
            assert_eq!(a.state.settings.hijri_adjust, want);
        }
        // Pick a zone from the list.
        a.screen = Screen::ClockSettings { cursor: 3 };
        press(&mut a, Event::Select);
        assert!(matches!(a.screen, Screen::Zones { .. }));
        let riyadh = tzdb::ZONES.iter().position(|z| z.id == "Asia/Riyadh").unwrap() as u16 + 1;
        a.screen = Screen::Zones { cursor: riyadh };
        press(&mut a, Event::Select);
        assert_eq!(a.state.time.zone, "Asia/Riyadh");
        assert_eq!(a.tz().offset_at(0).0, 3 * 3600);
        let back = Persisted::from_text(&a.state.to_text());
        assert_eq!(back.time, a.state.time);
        assert_eq!(back.settings, a.state.settings);
        // The face uses it: 2026-10-31 00:00 UTC is 03:00 in Makkah.
        let f = a.clock_face(1_793_404_800, None);
        assert_eq!((f.hour, f.minute, f.day, f.month), (3, 0, 31, 10));
    }
}

