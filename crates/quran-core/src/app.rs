//! Platform-independent application state: reading position, navigation
//! screens (go to page / surah / juz, bookmarks), settings and their
//! persistence. The simulator and the firmware both drive this with
//! [`Event`]s and call [`App::render`] to draw the current screen.
//!
//! The clock, Wi-Fi and update screens live in `screens`; work that needs
//! the network goes to the platform as a [`Request`] (see `net`).

mod hifz;
mod keyboard;
pub mod net;
mod progress;
mod reading;
mod screens;

pub use hifz::{Session, SessionKey, SessionKind};
pub use keyboard::{Keyboard, Purpose as KeyboardPurpose};
pub use net::{parse_networks, Network, Reply, Request, UpdateInfo, WifiConfig};
pub use progress::MIN_READ_S;
pub use reading::PageRender;
pub use screens::{Confirm, UPKEEP_EVERY_S, UPKEEP_RETRY_S, ZONE_AUTO};
use screens::Origin;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use quran_pack::{PackIndex, PageData, NO_AYAH, PAGE_COUNT};
use ttf_parser::GlyphId;

use crate::cache::GlyphCache;
use crate::canvas::Canvas;
use crate::fonts::FontSource;
use crate::layout::{layout_page, LayoutConfig, LayoutError, SIDEWAYS_LINES};
use crate::ornament::Frame;
use crate::output::Ink;
use crate::hifz::Hifz;
use crate::progress::Progress;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Full,
    TopHalf,
    BottomHalf,
}

/// What the running header's progress bar measures, between the juz and
/// the surah name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderProgress {
    /// Pages left until the next surah begins.
    Surah,
    /// Pages left until the next juz begins.
    Juz,
    /// The khatam's pages read today out of the daily goal (the surah's
    /// bar while there is no goal, khatam or date to count by).
    Goal,
    Off,
}

/// Reading with the device on its side: a third of the page (five lines) a
/// screen, the text as wide as the long side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sideways {
    Off,
    /// Turned counter-clockwise: the device's right edge is at the top.
    Left,
    /// Turned clockwise: the device's left edge is at the top.
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Mushaf,
    Reflow,
}

/// What the panel shows while the device sleeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepScreen {
    /// A hadith card from the pack.
    Hadith,
    /// The clock (time, Hijri and Gregorian dates), kept current.
    Clock,
    /// Reading progress: the khatam, the pace, the last days (see
    /// [`crate::progress::face`]); drawn once, never woken for.
    Progress,
    /// Memorize: today's plan, the week and the mountain; drawn once, like
    /// the progress (and through the same frontend path).
    Hifz,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub mode: Mode,
    pub view: View,
    pub sideways: Sideways,
    /// Which third of the page a sideways screen shows (0..=2).
    pub third: u8,
    pub onebit: bool,
    /// Dark mode: light text on a black page, for reading in the dark.
    pub dark: bool,
    /// Swap the meaning of the next/previous buttons and tap zones.
    pub swap_direction: bool,
    /// Full e-ink refresh every N page turns.
    pub full_refresh_every: u8,
    pub brightness: u8,
    pub warmth: u8,
    /// Mode B font size in pixels per em.
    pub reflow_em_px: u8,
    /// Decorative page frame like a printed mushaf's.
    pub frame: Frame,
    /// The running header's progress bar.
    pub header_progress: HeaderProgress,
    /// Stroke weight on the panel.
    pub ink: Ink,
    pub sleep_screen: SleepScreen,
    /// 24-hour clock; else 12-hour with AM / PM.
    pub clock_24h: bool,
    /// Arabic-Indic digits for the clock's time.
    pub arabic_digits: bool,
    /// Days added to the calculated Hijri date, -2..=2 (local moon sighting).
    pub hijri_adjust: i8,
    /// Install updates found by the daily check without asking.
    pub auto_update: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::Mushaf,
            view: View::Full,
            sideways: Sideways::Off,
            third: 0,
            onebit: false,
            dark: false,
            swap_direction: false,
            full_refresh_every: 6,
            brightness: 0,
            warmth: 50,
            reflow_em_px: 34,
            // A bare page, as quran-ios shows its 1441 pages.
            frame: Frame::Off,
            header_progress: HeaderProgress::Surah,
            ink: Ink::Dark,
            sleep_screen: SleepScreen::Hadith,
            clock_24h: false,
            arabic_digits: false,
            hijri_adjust: 0,
            auto_update: false,
        }
    }
}

/// Time keeping and update state that must survive restarts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeState {
    /// [`ZONE_AUTO`] (the update server's guess from the device's address)
    /// or the IANA id of a zone in `tzdb`.
    pub zone: String,
    /// The POSIX TZ rule in effect ("" = UTC).
    pub posix: String,
    /// The zone the server last named (shown with "auto").
    pub auto_zone: String,
    /// Unix seconds of the last time the clock was set from the internet.
    pub last_sync: i64,
    /// Unix seconds of the last update check.
    pub last_check: i64,
    /// Unix seconds the last automatic upkeep started (worked or not), so
    /// one that fails is not retried at once (see `App::upkeep_due`).
    pub last_try: i64,
    /// A newer release the last check found (build, version, notes).
    pub update_build: u32,
    pub update_version: String,
    pub update_notes: String,
}

impl Default for TimeState {
    fn default() -> Self {
        TimeState {
            zone: String::from(ZONE_AUTO),
            posix: String::new(),
            auto_zone: String::new(),
            last_sync: 0,
            last_check: 0,
            last_try: 0,
            update_build: 0,
            update_version: String::new(),
            update_notes: String::new(),
        }
    }
}

/// Everything that must survive power loss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Persisted {
    pub page: u16,
    pub bookmarks: Vec<u16>,
    pub settings: Settings,
    pub time: TimeState,
    /// The magnified line, so a wake or restart comes back to it.
    pub zoom: Option<Zoom>,
    /// The stack of places left by jumps, most recent first (see
    /// [`App::places`]).
    pub places: Vec<u16>,
    /// The khatam, pages read by day, the streak.
    pub progress: Progress,
    /// Memorization: surahs learned and reviewed, the lesson, the goal.
    pub hifz: Hifz,
}

impl Default for Persisted {
    /// A first start: page 1, no bookmarks, the default settings, nothing read or memorized.
    fn default() -> Self {
        Persisted {
            page: 1,
            bookmarks: Vec::new(),
            settings: Settings::default(),
            time: TimeState::default(),
            zoom: None,
            places: Vec::new(),
            progress: Progress::default(),
            hifz: Hifz::default(),
        }
    }
}

impl Persisted {
    /// Serialize as `key=value` lines (robust, human-readable, no_std).
    pub fn to_text(&self) -> String {
        let s = &self.settings;
        let mut out = String::new();
        let _ = writeln!(out, "page={}", self.page);
        let _ = write!(out, "bookmarks=");
        for (i, b) in self.bookmarks.iter().enumerate() {
            let _ = write!(out, "{}{}", if i > 0 { "," } else { "" }, b);
        }
        let _ = writeln!(out);
        let _ = writeln!(out, "mode={}", if s.mode == Mode::Reflow { "reflow" } else { "mushaf" });
        let _ = writeln!(out, "view={}", match s.view { View::Full => "full", View::TopHalf => "top", View::BottomHalf => "bottom" });
        let _ = writeln!(out, "sideways={}", match s.sideways { Sideways::Off => "off", Sideways::Left => "left", Sideways::Right => "right" });
        let _ = writeln!(out, "third={}", s.third);
        let _ = writeln!(out, "onebit={}", s.onebit as u8);
        let _ = writeln!(out, "dark={}", s.dark as u8);
        let _ = writeln!(out, "swap_direction={}", s.swap_direction as u8);
        let _ = writeln!(out, "full_refresh_every={}", s.full_refresh_every);
        let _ = writeln!(out, "brightness={}", s.brightness);
        let _ = writeln!(out, "warmth={}", s.warmth);
        let _ = writeln!(out, "reflow_em_px={}", s.reflow_em_px);
        let _ = writeln!(out, "frame={}", match s.frame { Frame::Off => "off", Frame::Plain => "plain", Frame::Ornate => "ornate" });
        let _ = writeln!(out, "header_progress={}", match s.header_progress { HeaderProgress::Surah => "surah", HeaderProgress::Juz => "juz", HeaderProgress::Goal => "goal", HeaderProgress::Off => "off" });
        let _ = writeln!(out, "ink={}", match s.ink { Ink::Normal => "normal", Ink::Dark => "dark", Ink::Bold => "bold" });
        let _ = writeln!(out, "sleep_screen={}", match s.sleep_screen { SleepScreen::Hadith => "hadith", SleepScreen::Clock => "clock", SleepScreen::Progress => "progress", SleepScreen::Hifz => "memorize" });
        let _ = writeln!(out, "clock_24h={}", s.clock_24h as u8);
        let _ = writeln!(out, "arabic_digits={}", s.arabic_digits as u8);
        let _ = writeln!(out, "hijri_adjust={}", s.hijri_adjust);
        let _ = writeln!(out, "auto_update={}", s.auto_update as u8);
        match self.zoom {
            Some(z) => {
                let _ = writeln!(out, "zoom={},{}", z.line, if z.forward { "f" } else { "b" });
            }
            None => {
                let _ = writeln!(out, "zoom=off");
            }
        }
        let _ = write!(out, "places=");
        for (i, p) in self.places.iter().enumerate() {
            let _ = write!(out, "{}{}", if i > 0 { "," } else { "" }, p);
        }
        let _ = writeln!(out);
        self.progress.write(&mut out);
        self.hifz.write(&mut out);
        let t = &self.time;
        let _ = writeln!(out, "zone={}", t.zone);
        let _ = writeln!(out, "posix={}", t.posix);
        let _ = writeln!(out, "auto_zone={}", t.auto_zone);
        let _ = writeln!(out, "last_sync={}", t.last_sync);
        let _ = writeln!(out, "last_check={}", t.last_check);
        let _ = writeln!(out, "last_try={}", t.last_try);
        let _ = writeln!(out, "update_build={}", t.update_build);
        let _ = writeln!(out, "update_version={}", t.update_version);
        let _ = writeln!(out, "update_notes={}", t.update_notes.replace(['\n', '\r'], " "));
        out
    }

    /// Parse [`to_text`](Self::to_text) output; unknown keys are ignored and
    /// missing keys keep defaults, so old files stay readable.
    pub fn from_text(text: &str) -> Self {
        let mut p = Persisted::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let num = v.parse::<u16>().ok();
            match k {
                "page" => p.page = num.filter(|n| (1..=PAGE_COUNT).contains(n)).unwrap_or(1),
                "bookmarks" => {
                    p.bookmarks = v.split(',').filter_map(|b| b.trim().parse::<u16>().ok()).filter(|n| (1..=PAGE_COUNT).contains(n)).collect();
                    p.bookmarks.sort_unstable();
                    p.bookmarks.dedup();
                }
                "mode" => p.settings.mode = if v == "reflow" { Mode::Reflow } else { Mode::Mushaf },
                "view" => p.settings.view = match v { "top" => View::TopHalf, "bottom" => View::BottomHalf, _ => View::Full },
                "sideways" => p.settings.sideways = match v { "left" => Sideways::Left, "right" => Sideways::Right, _ => Sideways::Off },
                "third" => p.settings.third = num.map(|n| n.min(2) as u8).unwrap_or(0),
                "onebit" => p.settings.onebit = num == Some(1),
                "dark" => p.settings.dark = num == Some(1),
                "swap_direction" => p.settings.swap_direction = num == Some(1),
                "full_refresh_every" => p.settings.full_refresh_every = num.map(|n| n.clamp(1, 50) as u8).unwrap_or(6),
                "brightness" => p.settings.brightness = num.map(|n| n.min(100) as u8).unwrap_or(0),
                "warmth" => p.settings.warmth = num.map(|n| n.min(100) as u8).unwrap_or(50),
                "reflow_em_px" => p.settings.reflow_em_px = num.map(|n| n.clamp(20, 72) as u8).unwrap_or(34),
                "frame" => p.settings.frame = match v { "ornate" => Frame::Ornate, "plain" => Frame::Plain, _ => Frame::Off },
                "header_progress" => p.settings.header_progress = match v { "juz" => HeaderProgress::Juz, "goal" => HeaderProgress::Goal, "off" => HeaderProgress::Off, _ => HeaderProgress::Surah },
                "ink" => p.settings.ink = match v { "normal" => Ink::Normal, "bold" => Ink::Bold, _ => Ink::Dark },
                "sleep_screen" => {
                    p.settings.sleep_screen = match v {
                        "clock" => SleepScreen::Clock,
                        "progress" => SleepScreen::Progress,
                        "memorize" => SleepScreen::Hifz,
                        _ => SleepScreen::Hadith,
                    }
                }
                "clock_24h" => p.settings.clock_24h = num == Some(1),
                "arabic_digits" => p.settings.arabic_digits = num == Some(1),
                "hijri_adjust" => p.settings.hijri_adjust = v.parse::<i8>().map(|n| n.clamp(-2, 2)).unwrap_or(0),
                "auto_update" => p.settings.auto_update = num == Some(1),
                "zoom" => {
                    p.zoom = v.split_once(',').and_then(|(l, d)| {
                        let line = l.trim().parse::<u8>().ok().filter(|&l| l < 32)?;
                        Some(Zoom { line, forward: d.trim() != "b" })
                    })
                }
                "places" => {
                    p.places.clear();
                    for n in v.split(',').filter_map(|b| b.trim().parse::<u16>().ok()).filter(|n| (1..=PAGE_COUNT).contains(n)) {
                        if !p.places.contains(&n) && p.places.len() < MAX_PLACES {
                            p.places.push(n);
                        }
                    }
                }
                "zone" => p.time.zone = if v == ZONE_AUTO || crate::tzdb::find(v).is_some() { String::from(v) } else { String::from(ZONE_AUTO) },
                "posix" => p.time.posix = if crate::time::Tz::parse(v).is_some() { String::from(v) } else { String::new() },
                "auto_zone" => p.time.auto_zone = String::from(v),
                "last_sync" => p.time.last_sync = v.parse().unwrap_or(0),
                "last_check" => p.time.last_check = v.parse().unwrap_or(0),
                "last_try" => p.time.last_try = v.parse().unwrap_or(0),
                "update_build" => p.time.update_build = v.parse().unwrap_or(0),
                "update_version" => p.time.update_version = String::from(v),
                "update_notes" => p.time.update_notes = String::from(v),
                _ => {
                    let _ = p.progress.read_key(k, v) || p.hifz.read_key(k, v);
                }
            }
        }
        p
    }
}

/// Input events, already mapped from buttons / touch by the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Physical "next" / "previous" (direction setting applied here).
    Next,
    Prev,
    /// Open / close the menu.
    Menu,
    Up,
    Down,
    Select,
    Back,
    Digit(u8),
    /// Toggle bookmark on the current page.
    Bookmark,
    /// Touch at device coordinates.
    Tap { x: u16, y: u16 },
    /// Two taps in quick succession (see [`crate::gesture::TapGate`]), at
    /// the first one's position: magnify the line there, or stop.
    DoubleTap { x: u16, y: u16 },
    /// Horizontal swipe: `dx < 0` means leftwards.
    Swipe { dx: i16 },
    /// Vertical swipe; `forward` = the finger moved up (reveal what follows).
    Scroll { forward: bool },
    /// A tap on a word of the page, while a listening session wants them
    /// ([`App::wants_words`]): the frontend turns the tap into this with
    /// [`App::word_at`]. `ayah` is the global ayah index, `word` 1-based.
    Word { ayah: u16, word: u16 },
}

/// What the platform must do after an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    /// Redraw; `full` requests a full e-ink refresh.
    Redraw { full: bool },
    /// Persisted state changed: save it (and redraw).
    Save,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Reading,
    Menu { cursor: u8 },
    GoToPage { digits: String },
    SurahList { cursor: u16 },
    JuzList { cursor: u16 },
    Bookmarks { cursor: u16 },
    Settings { cursor: u8 },
    /// Sleep screen, clock format, time zone, Hijri correction.
    ClockSettings { cursor: u8 },
    /// "Automatic", then the zones of `tzdb`.
    Zones { cursor: u16 },
    /// Wi-Fi & updates.
    Network { cursor: u8 },
    /// Networks in range, then "Other network…" and "Scan again".
    WifiList { networks: Vec<Network>, cursor: u16 },
    Keyboard(Keyboard),
    /// The platform is doing `request`; `progress` = (done, total) bytes.
    Working { request: Request, progress: Option<(u64, u64)> },
    /// A result; any input goes to `back`.
    Notice { title: String, lines: Vec<String>, back: Box<Screen> },
    /// A question with Cancel and an action button.
    Confirm { title: String, lines: Vec<String>, action: Confirm, back: Box<Screen> },
    /// The sleep clock, full screen, until any input.
    ClockPreview,
    /// Reading progress: show it, move or restart the khatam, choose it for
    /// the sleep screen.
    Progress { cursor: u8 },
    /// The daily goals to choose from, each with the day the khatam would
    /// be complete at it.
    Goal { cursor: u8 },
    /// The progress, full screen, until any input: back to Reading
    /// progress, or (`celebrate`: a khatam was just completed) the page.
    ProgressView { celebrate: bool },
    /// The khatam ending (see [`crate::progress::finale`]): its medallion
    /// drawing itself frame by frame (`step`, moved on by
    /// [`App::animate`]), then an ayah and a hadith, until any input; then
    /// the progress (or, `preview`: back to Reading progress).
    KhatamEnd { seed: u32, step: u8, preview: bool },
    /// Patches of the panel's two grays beside dither scales, to measure
    /// them (see [`crate::output::GrayLevels`]); until any input.
    GrayTest,
    /// Memorize: today's plan and the ways in (see [`crate::hifz`]).
    Hifz { cursor: u8 },
    /// The set as a mountain to climb, full screen.
    HifzMap,
    /// The set's parts as a list; `juz` != 0: that juz's only (from the
    /// mountain of a big set).
    HifzSurahs { cursor: u16, juz: u8 },
    /// One part (a short surah, or a page of a long one; by its surah and
    /// first ayah): practise it, have it heard, start over.
    HifzItem { surah: u8, from: u16, cursor: u8 },
    /// The lesson from class: ayat `from..=to` of `surah`.
    HifzLesson { surah: u8, from: u16, to: u16, cursor: u8 },
    /// Paged choices for a lesson field; the draft is retained on cancel.
    HifzLessonPick { surah: u8, from: u16, to: u16, field: u8, cursor: u16 },
    /// The set, the goal, the review a day, days a week, what is known
    /// already, the sleep screen.
    HifzGoal { cursor: u8 },
    /// What a learner knows from before, ticked (`picked`, a bit a row:
    /// the set's surahs when it is all short surahs, else the 30 juz) and
    /// then added to the reviews.
    /// `setup`: opened from the setup guide, which it goes back to.
    HifzKnown { cursor: u16, picked: u64, setup: bool },
    /// After reciting from memory: how it went.
    HifzGrade { cursor: u8 },
    /// After listening: stamp it memorized, or not yet.
    HifzStamp { cursor: u8 },
    /// A part just stamped, full screen, until any input; `day_done` when
    /// that stamp was the day's last review ("Done for today" comes next).
    HifzCelebrate { surah: u8, from: u16, day_done: bool },
    /// The day's reviews are all done, full screen, until any input.
    HifzDone,
    /// The learner's name and the rewards: set, add, move, remove.
    HifzRewards { cursor: u8 },
    /// The setup guide: one question a screen (`step`), each answer a row.
    HifzSetup { step: u8, cursor: u8 },
    /// The near goal: how far to get (`step` 0, a stretch a row), then by
    /// when (`step` 1, for stretch `pick`).
    HifzTarget { step: u8, cursor: u8, pick: u8 },
}

/// The line magnified on the reading screen (double tap; see
/// [`crate::layout::PageLayout::magnify`]). `line` is where the reader is,
/// as a line of the page: when it is not an ayah line (a surah header, or
/// the first line of a page just turned to) the nearest ayah line shown is
/// magnified, looking forward from it, or back when `forward` is false.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Zoom {
    pub line: u8,
    pub forward: bool,
}

/// Everything the reading screen's frame depends on besides the pack and
/// the device: two apps with the same key draw the same reading frame, so
/// a frontend can keep frames under it (and must not reuse one across a
/// change of key: a new ink weight, the bookmark ribbon, a magnified line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameKey {
    pub page: u16,
    pub view: View,
    /// `Some(left)` while sideways (see [`App::sideways`]), with the third
    /// shown.
    pub sideways: Option<bool>,
    pub third: u8,
    /// 1-bit rather than gray: the frontends keep frames converted.
    pub onebit: bool,
    /// Dark mode: the frontends keep frames converted.
    pub dark: bool,
    /// The frame in effect and the ink weight.
    pub frame: Frame,
    pub ink: Ink,
    pub header_progress: HeaderProgress,
    /// The day's pages and the daily goal, when the header shows them.
    pub goal: Option<(u16, u16)>,
    /// The magnified line, if one is.
    pub zoom: Option<Zoom>,
    pub bookmarked: bool,
    /// A memorization session's part, hidden words and marks.
    pub hifz: Option<SessionKey>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MenuId {
    /// Recent reading places in a single sliding card:
    /// `places()[App::card]`, with arrows to slide through the others.
    Places,
    GoTo,
    Surah,
    Juz,
    Bookmarks,
    Hifz,
    Progress,
    Settings,
    Clock,
    Network,
    Bookmark,
    Zoom,
}

const MENU_ALL: [(MenuId, &str); 11] = [
    (MenuId::GoTo, "Go to page"),
    (MenuId::Surah, "Surah"),
    (MenuId::Juz, "Juz"),
    (MenuId::Bookmarks, "Bookmarks"),
    (MenuId::Hifz, "Memorize"),
    (MenuId::Progress, "Reading progress"),
    (MenuId::Settings, "Settings"),
    (MenuId::Clock, "Clock & sleep"),
    (MenuId::Network, "Wi-Fi & updates"),
    (MenuId::Bookmark, "Toggle bookmark"),
    (MenuId::Zoom, "Zoom a line"),
];
/// What the device can do; settings that need a missing capability are not
/// shown (a setting that does nothing is worse than no setting).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Caps {
    /// Front light with brightness control.
    pub frontlight: bool,
    /// The front light's colour can be warmed too (X4; not the Glo HD).
    pub warmth: bool,
    /// Mode B (reflowed ayah runs) is rendered by this build.
    pub reflow: bool,
    /// The frontend can show a sideways screen (see [`Sideways`]).
    pub sideways: bool,
    /// Wi-Fi for setting the clock and fetching updates.
    pub wifi: bool,
    /// A clock that keeps time through sleep (an RTC), for the sleep clock.
    pub clock: bool,
    /// Installing an update replaces the stock firmware kept in the other
    /// app slot (X4): the confirmation says so.
    pub stock_slot: bool,
    /// Updates come over the USB cable only (BOOX Picco: one app slot).
    pub usb_update: bool,
    /// No touch screen: show the keyboard's cursor.
    pub buttons_only: bool,
    /// Offer the gray test screen in Settings (a calibration aid, off for
    /// readers).
    pub gray_test: bool,
}

impl Default for Caps {
    /// The X4 Pro's: a front light with warmth, nothing else.
    fn default() -> Self {
        // The X4 has a front light; reflow rendering is not wired up yet.
        Caps { frontlight: true, warmth: true, reflow: false, sideways: false, wifi: false, clock: false, stock_slot: false, usb_update: false, buttons_only: false, gray_test: false }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SettingId {
    Sideways,
    View,
    Mode,
    Rendering,
    Dark,
    Direction,
    FullRefresh,
    FrontLight,
    Warmth,
    Frame,
    HeaderProgress,
    Ink,
    GrayTest,
}

const SETTINGS_ALL: [(SettingId, &str); 13] = [
    (SettingId::Sideways, "Sideways"),
    (SettingId::View, "View"),
    (SettingId::Mode, "Mode"),
    (SettingId::Rendering, "Text rendering"),
    (SettingId::Dark, "Dark mode"),
    (SettingId::Direction, "Page buttons"),
    (SettingId::FullRefresh, "Clear ghosting"),
    (SettingId::FrontLight, "Front light"),
    (SettingId::Warmth, "Warmth"),
    (SettingId::Frame, "Page border"),
    (SettingId::HeaderProgress, "Progress bar"),
    (SettingId::Ink, "Ink weight"),
    (SettingId::GrayTest, "Gray test"),
];
const UI_ZOOM: u32 = 3;
/// Places kept in the stack to go back to.
const MAX_PLACES: usize = 5;
/// Width of the one-row card's arrow zones, in pixels.
const CARD_ARROW_W: i32 = 48;
/// List rows a screen shows: portrait, and on the short sideways screen.
const ROWS: u16 = 14;
const SIDEWAYS_ROWS: u16 = 9;
/// The shortest a menu or list row gets on a sideways screen, in pixels:
/// past this a screen pages instead of squeezing its rows (the X4 on its
/// side is only 480 pixels tall).
const MIN_ROW_H: f32 = 50.0;

#[derive(Clone)]
pub struct App {
    pub state: Persisted,
    pub screen: Screen,
    pub turns_since_full: u8,
    /// Layout config template (margins, frame…); `view` is applied on top.
    pub cfg: LayoutConfig,
    pub caps: Caps,
    /// The saved Wi-Fi network (`wifi.txt`).
    pub wifi: WifiConfig,
    /// `wifi` changed since it was last written.
    pub wifi_dirty: bool,
    /// A network being joined, saved once the join succeeds.
    pending_wifi: Option<WifiConfig>,
    /// Unix seconds now, when the device's clock is set; the platform
    /// keeps it current.
    pub now: Option<i64>,
    /// Battery charge in percent, when the platform knows it.
    pub battery: Option<u8>,
    /// This firmware: version and build (shown on Wi-Fi & updates).
    pub firmware: (&'static str, u32),
    request: Option<Request>,
    origin: Origin,
    /// The magnified line, while one is (kept in `state.zoom` too, so it
    /// survives sleep and restarts).
    pub zoom: Option<Zoom>,
    /// The place the one-row card shows: an index into [`App::places`].
    pub card: u8,
    /// When the page on screen came up (Unix seconds, when the clock is
    /// set), to tell reading it from flipping past it (see `note_read`).
    arrived: Option<i64>,
    /// The page on screen is counted as read already (a turn on at the
    /// last page, which stays).
    counted: bool,
    /// A memorization session on the reading screen (see [`Session`]).
    pub session: Option<Session>,
    /// The memorization records have been fitted to the pack's parts
    /// since the app began (see [`crate::hifz::Hifz::fit`]).
    hifz_fitted: bool,
    /// Randomness from the frontend (input times, a hardware generator),
    /// mixed into the khatam ending's seed so no two are alike.
    pub entropy: u32,
    /// The khatam ending's ayah: its global index and glyphs, once the
    /// frontend has read them (see [`App::wanted_ayah`]).
    khatam_ayah: Option<(u16, Vec<quran_pack::GlyphRec>)>,
    /// Failed reads of that record (see [`App::give_ayah`]).
    ayah_misses: u8,
}

impl App {
    /// The reader on the saved `state`, on the reading screen; the khatam takes
    /// the page it opens on as arrived at.
    pub fn new(state: Persisted) -> Self {
        let zoom = state.zoom;
        let mut state = state;
        // Opening on the khatam's next page (or on Al-Fatiha with none in
        // progress) is being on it, as after a turn to it.
        state.progress.arrive(state.page, false);
        App {
            state,
            screen: Screen::Reading,
            turns_since_full: 0,
            cfg: LayoutConfig::x4_full(),
            caps: Caps::default(),
            wifi: WifiConfig::default(),
            wifi_dirty: false,
            pending_wifi: None,
            now: None,
            battery: None,
            firmware: ("dev", 0),
            request: None,
            origin: Origin::Screen,
            zoom,
            card: 0,
            arrived: None,
            counted: false,
            session: None,
            hifz_fitted: false,
            entropy: 0,
            khatam_ayah: None,
            ayah_misses: 0,
        }
    }

    /// The menu this device shows.
    fn menu(&self) -> Vec<(MenuId, &'static str)> {
        let items = self.menu_items();
        let card = if self.places().is_empty() { Vec::new() } else { alloc::vec![(MenuId::Places, "")] };
        card.into_iter().chain(items).collect()
    }

    fn menu_items(&self) -> Vec<(MenuId, &'static str)> {
        MENU_ALL
            .iter()
            .copied()
            .filter(|(id, _)| match id {
                MenuId::Clock => self.caps.clock,
                MenuId::Network => self.caps.wifi,
                // Touch screens zoom with a double tap; buttons need a way in.
                MenuId::Zoom => self.caps.buttons_only && self.state.settings.mode == Mode::Mushaf,
                _ => true,
            })
            .collect()
    }

    /// Recent places always occupy one row, leaving room for menu actions.
    fn card_rows(&self) -> u16 {
        u16::from(!self.places().is_empty())
    }

    /// The place the one-row card shows, kept in range as places come and go.
    fn card_place(&self) -> usize {
        (self.card as usize).min(self.places().len().saturating_sub(1))
    }

    /// Show the next (older) or previous place on the one-row card; false
    /// at an end.
    fn card_step(&mut self, older: bool) -> bool {
        let (i, n) = (self.card_place(), self.places().len());
        let to = if older { i + 1 } else { i.wrapping_sub(1) };
        if to >= n {
            return false;
        }
        self.card = to as u8;
        true
    }

    /// The card's box (x, y, w, h) around the stack's rows.
    fn card_rect(&self) -> (i32, i32, i32, i32) {
        let c = self.ui_cfg();
        let top = c.margin_top as f32 + self.row_h() * 1.2;
        let h = self.row_h() * self.card_rows() as f32;
        (c.margin_left as i32, top as i32 + 2, (c.width - c.margin_left - c.margin_right) as i32, h as i32 - 4)
    }

    /// First of the two visible places; keep two visible at the final stop.
    fn card_first(&self) -> usize {
        self.card_place().min(self.places().len().saturating_sub(2))
    }

    /// Outer arrows browse; each half of the card opens its own place.
    fn card_tap(&mut self, x: u16) -> Action {
        let (cx, _, w, _) = self.card_rect();
        let x = x as i32;
        let moved = if x < cx + CARD_ARROW_W {
            self.card_step(false)
        } else if x > cx + w - CARD_ARROW_W {
            self.card_step(true)
        } else {
            let count = self.places().len().min(2);
            let slot = usize::from(count == 2 && x >= cx + w / 2);
            let page = self.places()[self.card_first() + slot];
            return self.jump(page);
        };
        if moved { Action::Redraw { full: false } } else { Action::None }
    }

    /// Where the reader can go back to: the pages each jump left, most
    /// recent first, without the one being read now (or next to it).
    /// Reading on into a place merges the two.
    pub fn places(&self) -> Vec<u16> {
        let now = self.state.page;
        self.state.places.iter().copied().filter(|&p| p.abs_diff(now) > 1).collect()
    }

    /// Before a jump from the current page to `to` (a list, Go to page, the
    /// stack): push the page left onto the stack, and take off a place `to`
    /// lands on or next to (the reader is there now).
    fn note_jump(&mut self, to: u16) {
        let from = self.state.page;
        if to == from {
            return;
        }
        // A jump is not reading on: the khatam moves only if it lands on it.
        self.state.progress.arrive(to, true);
        let places = &mut self.state.places;
        places.retain(|&p| p != from);
        places.insert(0, from);
        places.retain(|&p| p.abs_diff(to) > 1);
        places.truncate(MAX_PLACES);
    }

    /// The settings this device shows, in order.
    fn settings(&self) -> Vec<(SettingId, &'static str)> {
        SETTINGS_ALL
            .iter()
            .copied()
            .filter(|(id, _)| match id {
                SettingId::FrontLight => self.caps.frontlight,
                SettingId::Warmth => self.caps.frontlight && self.caps.warmth,
                SettingId::Mode => self.caps.reflow,
                SettingId::Sideways => self.caps.sideways,
                // Full / half page does not apply to a sideways screen.
                SettingId::View => self.sideways().is_none(),
                SettingId::GrayTest => self.caps.gray_test,
                _ => true,
            })
            .collect()
    }

    fn settings_len(&self) -> u8 {
        self.settings().len() as u8
    }

    /// The screen is drawn in exact tones (the gray test): the frontend
    /// should convert it with [`crate::output::raw_planes`], not the
    /// reading curve and diffusion.
    pub fn raw_tones(&self) -> bool {
        matches!(self.screen, Screen::GrayTest)
    }

    /// A full-screen view (the clock, the progress, the gray test): coming
    /// to one from another screen deserves a full refresh, as going back to
    /// the page does.
    pub fn full_view(&self) -> bool {
        matches!(self.screen, Screen::ClockPreview | Screen::ProgressView { .. } | Screen::KhatamEnd { .. } | Screen::GrayTest | Screen::HifzMap | Screen::HifzCelebrate { .. } | Screen::HifzDone)
    }

    pub fn page(&self) -> u16 {
        self.state.page
    }

    /// `Some(left)` while the sideways view is on (and the device can show it).
    pub fn sideways(&self) -> Option<bool> {
        match self.state.settings.sideways {
            Sideways::Left if self.caps.sideways => Some(true),
            Sideways::Right if self.caps.sideways => Some(false),
            _ => None,
        }
    }

    /// The decorative frame in effect: a sideways screen has no room for one.
    fn frame(&self) -> Frame {
        if self.sideways().is_some() {
            Frame::Off
        } else {
            self.state.settings.frame
        }
    }

    /// The screen's template for the current orientation: `cfg`, or `cfg`
    /// turned on its side.
    fn base(&self) -> LayoutConfig {
        match self.sideways() {
            Some(left) => self.cfg.sideways(left),
            None => self.cfg,
        }
    }

    /// List rows this screen shows (fewer sideways, so a row stays as tall
    /// as the UI text needs).
    fn rows(&self) -> u16 {
        if self.sideways().is_some() {
            // The paging screens keep their rows at least MIN_ROW_H tall and
            // page the rest; the others show all they have.
            let fit = || {
                let c = self.ui_cfg();
                let h = (c.height - c.margin_top - c.margin_bottom) as f32;
                ((h / MIN_ROW_H - 2.2) as u16).max(3)
            };
            match self.screen {
                Screen::Menu { .. } => fit().min(SIDEWAYS_ROWS.max(self.menu().len() as u16)),
                Screen::Settings { .. }
                | Screen::SurahList { .. }
                | Screen::JuzList { .. }
                | Screen::Bookmarks { .. }
                | Screen::ClockSettings { .. }
                | Screen::Zones { .. }
                | Screen::Network { .. }
                | Screen::WifiList { .. }
                | Screen::Hifz { .. }
                | Screen::HifzSurahs { .. }
                | Screen::HifzItem { .. }
                | Screen::HifzLesson { .. }
                | Screen::HifzLessonPick { .. }
                | Screen::HifzGoal { .. }
                | Screen::HifzKnown { .. }
                | Screen::HifzGrade { .. }
                | Screen::HifzStamp { .. }
                | Screen::HifzRewards { .. }
                | Screen::HifzSetup { .. }
                | Screen::HifzTarget { .. } => fit().min(SIDEWAYS_ROWS),
                _ => SIDEWAYS_ROWS,
            }
        } else if matches!(self.screen, Screen::Menu { .. }) {
            // One sliding places card leaves room for settings-sized rows
            // (one more for the zoom action on button-only readers).
            10.max(self.menu_items().len() as u16 + u16::from(!self.places().is_empty()))
        } else if matches!(self.screen, Screen::Goal { .. }) {
            // Every goal on one page, tall enough for two lines, and a note.
            progress::GOALS.len() as u16 + 1
        } else if matches!(
            self.screen,
            Screen::Settings { .. }
                | Screen::ClockSettings { .. }
                | Screen::Network { .. }
                | Screen::Progress { .. }
                | Screen::Hifz { .. }
                | Screen::HifzItem { .. }
                | Screen::HifzLesson { .. }
                | Screen::HifzLessonPick { .. }
                | Screen::HifzGoal { .. }
                | Screen::HifzRewards { .. }
                | Screen::HifzSetup { .. }
                | Screen::HifzTarget { .. }
                | Screen::HifzGrade { .. }
                | Screen::HifzStamp { .. }
        ) {
            10
        } else {
            ROWS
        }
    }

    /// Width and height of the screen the app draws now, in pixels: the
    /// frontend sizes its canvas to this (it swaps when sideways goes on).
    pub fn screen_size(&self) -> (u32, u32) {
        let c = self.base();
        (c.width, c.height)
    }

    pub fn layout_config(&self) -> LayoutConfig {
        let mut c = self.base();
        // `chrome_ink` names the gray under Ink::Normal; keep that gray
        // when the ink setting steepens the tone curve.
        c.chrome_ink = self.state.settings.ink.chrome(c.chrome_ink);
        // The decorative frame needs room outside the text and the header /
        // footer bands; a sideways screen has none to spare.
        let frame = self.frame();
        // Frame proportions follow the visible width, the one it is drawn in.
        let visible = c.width - c.inset_left - c.inset_right;
        let m = frame.metrics(visible);
        // Margins are measured from the visible edge: the bezel inset comes
        // first, then the frame or the plain margin, whichever is wider.
        c.margin_left = c.inset_left + c.margin_left.max(m.side);
        c.margin_right = c.inset_right + c.margin_right.max(m.side);
        c.margin_top = c.inset_top + c.margin_top.max(m.top);
        c.margin_bottom = c.inset_bottom + c.margin_bottom.max(m.bottom);
        if frame.band(visible).is_some() {
            // The running header and the page number sit in the ornament
            // band, as in the printed mushaf, so the text gets their rows.
            c.header_h = 0;
            c.footer_h = 0;
        }
        if self.sideways().is_some() {
            c.first_line = self.state.settings.third.min(2) * SIDEWAYS_LINES;
            c.line_count = SIDEWAYS_LINES;
            return c;
        }
        match self.state.settings.view {
            View::Full => {}
            View::TopHalf => {
                c.first_line = 0;
                c.line_count = 8;
            }
            View::BottomHalf => {
                c.first_line = 7;
                c.line_count = 8;
            }
        }
        c
    }

    pub fn is_bookmarked(&self) -> bool {
        self.state.bookmarks.binary_search(&self.state.page).is_ok()
    }

    /// What the header's daily-goal bar shows: the khatam's pages read
    /// today and the goal. None when the bar measures something else, or
    /// there is no goal, khatam or date to count by.
    fn header_goal(&self) -> Option<(u16, u16)> {
        let p = &self.state.progress;
        if self.state.settings.header_progress != HeaderProgress::Goal || p.goal == 0 || p.khatam.is_none() {
            return None;
        }
        Some((p.on(self.today()?).khatam, p.goal))
    }

    /// For a frontend drawing the next page ahead of the turn: take the
    /// page on screen as read by then, so the frame drawn ahead carries
    /// the count the header will show (it only matters to the daily-goal
    /// bar; a page flipped past in seconds is drawn again).
    pub fn assume_read(&mut self) {
        if self.state.settings.header_progress == HeaderProgress::Goal {
            self.arrived = None;
        }
    }

    /// The key of the reading screen this app draws (see [`FrameKey`]).
    pub fn frame_key(&self) -> FrameKey {
        let s = &self.state.settings;
        FrameKey {
            page: self.state.page,
            view: s.view,
            sideways: self.sideways(),
            third: s.third,
            onebit: s.onebit,
            dark: s.dark,
            frame: self.frame(),
            ink: s.ink,
            header_progress: s.header_progress,
            goal: self.header_goal(),
            zoom: self.zoom,
            bookmarked: self.is_bookmarked(),
            hifz: self.session_key(),
        }
    }

    /// Put the reader on `page`, by a turn or a jump: note it for the
    /// reading progress, merge a place it lands next to, start a half or
    /// third view at its top, keep a magnified line magnified, and count
    /// the turn toward a full refresh. Save when the page changed.
    fn go_to(&mut self, page: u16) -> Action {
        let page = page.clamp(1, PAGE_COUNT);
        if page == self.state.page {
            return Action::Redraw { full: false };
        }
        self.state.page = page;
        self.state.progress.arrive(page, false);
        self.arrived = self.now;
        self.counted = false;
        // Reading on into a place (or next to it): they are one place now.
        self.state.places.retain(|&p| p.abs_diff(page) > 1);
        self.turns_since_full += 1;
        let full = self.turns_since_full >= self.state.settings.full_refresh_every;
        if full {
            self.turns_since_full = 0;
        }
        // The page (and half-page position) must survive power loss.
        if self.state.settings.view == View::BottomHalf {
            self.state.settings.view = View::TopHalf;
        }
        self.state.settings.third = 0;
        // A magnified line stays magnified: the new page's first one.
        if self.zoom.is_some() {
            self.zoom = Some(Zoom { line: 0, forward: true });
        }
        Action::Save
    }

    /// Advance by one unit of reading (half page in half views), the
    /// direction setting applied.
    fn turn(&mut self, forward: bool) -> Action {
        self.advance(forward != self.state.settings.swap_direction)
    }

    /// Advance by one unit of reading, `forward` as it is. Turning on from
    /// a page's last screen counts the page as read (see `note_read`).
    fn advance(&mut self, forward: bool) -> Action {
        if self.sideways().is_some() {
            let third = self.state.settings.third.min(2);
            return match forward {
                true if third < 2 => {
                    self.state.settings.third = third + 1;
                    Action::Save
                }
                false if third > 0 => {
                    self.state.settings.third = third - 1;
                    Action::Save
                }
                true if self.state.page < PAGE_COUNT => {
                    self.note_read();
                    self.go_to(self.state.page + 1)
                }
                true => self.read_last_page(),
                false if self.state.page > 1 => {
                    let a = self.go_to(self.state.page - 1);
                    // Land on the last third of the previous page.
                    self.state.settings.third = 2;
                    a
                }
                _ => Action::None,
            };
        }
        match (self.state.settings.view, forward) {
            (View::TopHalf, true) => {
                self.state.settings.view = View::BottomHalf;
                Action::Save
            }
            (View::BottomHalf, false) => {
                self.state.settings.view = View::TopHalf;
                Action::Save
            }
            (View::BottomHalf, true) | (View::Full, true) => {
                if self.state.page < PAGE_COUNT {
                    self.note_read();
                    self.go_to(self.state.page + 1)
                } else {
                    self.read_last_page()
                }
            }
            (View::TopHalf, false) | (View::Full, false) => {
                if self.state.page > 1 {
                    let half = self.state.settings.view == View::TopHalf;
                    let a = self.go_to(self.state.page - 1);
                    if half {
                        // Land on the bottom half of the previous page.
                        self.state.settings.view = View::BottomHalf;
                    }
                    a
                } else {
                    Action::None
                }
            }
        }
    }

    fn toggle_bookmark(&mut self) -> Action {
        match self.state.bookmarks.binary_search(&self.state.page) {
            Ok(i) => {
                self.state.bookmarks.remove(i);
            }
            Err(i) => self.state.bookmarks.insert(i, self.state.page),
        }
        Action::Save
    }

    /// The frontend should hold taps for a moment to see whether a second
    /// one follows (see [`crate::gesture::TapGate`]): only the Mushaf
    /// reading screen uses double taps, every other screen wants its taps
    /// at once.
    pub fn holds_taps(&self) -> bool {
        self.screen == Screen::Reading && self.state.settings.mode == Mode::Mushaf && self.session.is_none()
    }

    /// Lines of the page this screen shows: `first..end`.
    fn shown_lines(&self, page: Option<&PageData<'_>>) -> (u8, u8) {
        let c = self.layout_config();
        let end = c.first_line + c.line_count;
        (c.first_line, page.map(|p| end.min(p.line_count())).unwrap_or(end))
    }

    /// The line magnified on `page`, if one is: the ayah line nearest to
    /// [`Zoom::line`] among the lines shown, in its direction.
    pub fn zoom_line(&self, page: &PageData<'_>) -> Option<u8> {
        let z = self.zoom?;
        let (first, end) = self.shown_lines(Some(page));
        if end <= first {
            return None;
        }
        let ayah = |&i: &u8| page.line(i).map(|l| l.kind == quran_pack::LineKind::Ayah && l.glyph_count > 0).unwrap_or(false);
        let at = z.line.clamp(first, end - 1);
        if z.forward {
            (at..end).find(ayah).or_else(|| (first..at).rev().find(ayah))
        } else {
            (first..=at).rev().find(ayah).or_else(|| (at..end).find(ayah))
        }
    }

    /// The page line at screen height `y`.
    fn line_at(&self, y: u16) -> u8 {
        let c = self.layout_config();
        let slot = ((y as f32 - c.text_top()) / c.line_pitch()).max(0.0) as u8;
        c.first_line + slot.min(c.line_count.saturating_sub(1))
    }

    /// Move the magnifier one ayah line on (`forward`) or back. Past the
    /// last line shown it moves on to the next half, third or page, and
    /// magnifies its first line (going back, its last).
    fn zoom_step(&mut self, forward: bool, page: Option<&PageData<'_>>) -> Action {
        let Some(z) = self.zoom else { return Action::None };
        let (first, end) = self.shown_lines(page);
        let next = match page {
            Some(pd) => {
                let ayah = |&i: &u8| pd.line(i).map(|l| l.kind == quran_pack::LineKind::Ayah && l.glyph_count > 0).unwrap_or(false);
                self.zoom_line(pd).and_then(|cur| if forward { (cur + 1..end).find(ayah) } else { (first..cur).rev().find(ayah) })
            }
            // Without the page, line by line.
            None => {
                let cur = z.line.clamp(first, end.saturating_sub(1).max(first));
                if forward { (cur + 1 < end).then_some(cur + 1) } else { (cur > first).then(|| cur - 1) }
            }
        };
        if let Some(line) = next {
            self.zoom = Some(Zoom { line, forward });
            return Action::Redraw { full: false };
        }
        let at = (self.state.page, self.state.settings.view, self.state.settings.third);
        let a = self.advance(forward);
        // Moved on (not just the last page counted where it stands).
        if (self.state.page, self.state.settings.view, self.state.settings.third) != at {
            let c = self.layout_config();
            self.zoom = Some(if forward { Zoom { line: c.first_line, forward } } else { Zoom { line: c.first_line + c.line_count - 1, forward } });
        }
        a
    }

    /// The reading screen while a line is magnified, and the double tap
    /// that starts it: the buttons, taps and swipes move the magnifier
    /// instead of the page. `None` = not a zoom event.
    fn handle_zoom(&mut self, ev: Event, page: Option<&PageData<'_>>) -> Option<Action> {
        if self.state.settings.mode != Mode::Mushaf {
            self.zoom = None;
            return None;
        }
        if let Event::DoubleTap { y, .. } = ev {
            if self.zoom.take().is_some() {
                return Some(Action::Redraw { full: false });
            }
            let z = Zoom { line: self.line_at(y), forward: true };
            self.zoom = Some(z);
            // Nothing to magnify here (a page of headers only): stay as is.
            if page.is_some_and(|p| self.zoom_line(p).is_none()) {
                self.zoom = None;
                return Some(Action::None);
            }
            return Some(Action::Redraw { full: false });
        }
        self.zoom?;
        let swap = self.state.settings.swap_direction;
        Some(match ev {
            Event::Next => self.zoom_step(!swap, page),
            Event::Prev => self.zoom_step(swap, page),
            Event::Swipe { dx } => self.zoom_step((dx < 0) != swap, page),
            // Up and down, as the magnified text reads: the upper half of
            // the screen goes back a line, the lower half on.
            Event::Tap { y, .. } => self.zoom_step(y as u32 >= self.base().height / 2, page),
            Event::Scroll { forward } => self.zoom_step(forward, page),
            Event::Down => self.zoom_step(true, page),
            Event::Up => self.zoom_step(false, page),
            Event::Back => {
                self.zoom = None;
                Action::Redraw { full: false }
            }
            _ => return None,
        })
    }

    /// Fit the memorize records to the pack's parts, once a run (see
    /// [`Hifz::fit`](crate::hifz::Hifz::fit)). True when they changed and
    /// the state should be saved. A reader that has the pack at start-up
    /// calls this then, so copies of the app made later (to look a turn
    /// ahead) do not each fit again.
    pub fn fit_hifz(&mut self, idx: &PackIndex<'_>) -> bool {
        if self.hifz_fitted {
            return false;
        }
        self.hifz_fitted = true;
        !self.state.hifz.entries.is_empty() && self.state.hifz.fit(&crate::hifz::Catalog::from_pack(idx))
    }

    pub fn handle(&mut self, ev: Event, idx: &PackIndex<'_>) -> Action {
        self.handle_page(ev, idx, None)
    }

    /// [`handle`](Self::handle) with the current page's record, which a
    /// magnified line needs to find the next ayah line (without it, it
    /// steps through the page's lines one by one).
    pub fn handle_page(&mut self, ev: Event, idx: &PackIndex<'_>, page: Option<&PageData<'_>>) -> Action {
        // Once a run, at the first event (the pack is there now): records
        // that are not the pack's parts are spread over them.
        let refit = self.fit_hifz(idx);
        let action = self.handle_page_inner(ev, idx, page);
        // The zoomed line is saved like the page, so the reader wakes to it.
        if self.zoom != self.state.zoom {
            self.state.zoom = self.zoom;
            return Action::Save;
        }
        if refit {
            return Action::Save;
        }
        action
    }

    /// [`handle_page`](Self::handle_page) without the zoom's save: the
    /// screens with their own handlers first (settings, Memorize, a session on
    /// the page, the magnifier), then the reading screen, the menu and the lists.
    fn handle_page_inner(&mut self, ev: Event, idx: &PackIndex<'_>, page: Option<&PageData<'_>>) -> Action {
        // Only the reading screen knows double taps.
        let ev = match ev {
            Event::DoubleTap { x, y } if self.screen != Screen::Reading || self.state.settings.mode != Mode::Mushaf => Event::Tap { x, y },
            ev => ev,
        };
        if let Some(a) = self.handle_extra(ev) {
            return a;
        }
        if let Some(a) = self.handle_hifz(ev, idx) {
            return a;
        }
        let screen = self.screen.clone();
        if screen == Screen::Reading {
            if self.session.is_some() {
                if let Some(a) = self.handle_session(ev, idx) {
                    return a;
                }
            }
            if let Some(a) = self.handle_zoom(ev, page) {
                return a;
            }
        }
        match screen {
            Screen::Reading => match ev {
                Event::Next => self.turn(true),
                Event::Prev => self.turn(false),
                // Reading is right-to-left: the left third of the screen is
                // "forward", the right third "back", the middle opens the menu.
                Event::Tap { x, .. } => {
                    let w = self.base().width as u16;
                    if x < w / 3 {
                        self.turn(true)
                    } else if x > w * 2 / 3 {
                        self.turn(false)
                    } else {
                        self.open_menu()
                    }
                }
                Event::Swipe { dx } => self.turn(dx < 0),
                Event::Menu | Event::Select => self.open_menu(),
                Event::Bookmark => self.toggle_bookmark(),
                Event::Digit(d) => {
                    let mut digits = String::new();
                    let _ = write!(digits, "{d}");
                    self.screen = Screen::GoToPage { digits };
                    Action::Redraw { full: false }
                }
                _ => Action::None,
            },
            Screen::Menu { cursor } => match ev {
                // On the one-row card, Next / Prev (all the X4's side keys
                // send) go through its places before moving on; Up / Down
                // go row by row.
                Event::Prev if self.on_card(cursor) && self.card_step(false) => Action::Redraw { full: false },
                Event::Next if self.on_card(cursor) && self.card_step(true) => Action::Redraw { full: false },
                Event::Up | Event::Prev => {
                    let n = self.menu().len() as u8;
                    let to = (cursor + n - 1) % n;
                    if self.on_card(to) {
                        // Coming up onto the card: its last place first.
                        self.card = self.places().len().saturating_sub(1) as u8;
                    }
                    self.screen = Screen::Menu { cursor: to };
                    Action::Redraw { full: false }
                }
                Event::Down | Event::Next => {
                    let n = self.menu().len() as u8;
                    let to = (cursor + 1) % n;
                    if self.on_card(to) {
                        self.card = 0;
                    }
                    self.screen = Screen::Menu { cursor: to };
                    Action::Redraw { full: false }
                }
                Event::Tap { x, y } => match self.list_tap(cursor as u16, self.menu().len() as u16, x, y) {
                    ListTap::Row(i) => {
                        let i = i as u8;
                        self.screen = Screen::Menu { cursor: i };
                        if self.on_card(i) {
                            return self.card_tap(x);
                        }
                        self.activate_menu(i, idx)
                    }
                    // The footer band pages, as in the lists.
                    ListTap::Page(to) => {
                        if self.on_card(to as u8) {
                            self.card = 0;
                        }
                        self.screen = Screen::Menu { cursor: to as u8 };
                        Action::Redraw { full: false }
                    }
                    // Title band or empty space: back to the page.
                    ListTap::Title | ListTap::Empty => self.back_to_reading(),
                },
                Event::Select => self.activate_menu(cursor, idx),
                // A swipe slides the one-row card: leftwards to an older place.
                Event::Swipe { dx } if self.on_card(cursor) => {
                    if self.card_step(dx < 0) { Action::Redraw { full: false } } else { Action::None }
                }
                Event::Back | Event::Menu | Event::Swipe { .. } => self.back_to_reading(),
                Event::Digit(d) => {
                    let mut digits = String::new();
                    let _ = write!(digits, "{d}");
                    self.screen = Screen::GoToPage { digits };
                    Action::Redraw { full: false }
                }
                _ => Action::None,
            },
            Screen::GoToPage { mut digits } => match ev {
                Event::Digit(d) if digits.len() < 3 => {
                    let _ = write!(digits, "{d}");
                    self.screen = Screen::GoToPage { digits };
                    Action::Redraw { full: false }
                }
                Event::Up | Event::Prev | Event::Down | Event::Next => {
                    let cur: u16 = digits.parse().unwrap_or(self.state.page);
                    let n = if matches!(ev, Event::Up | Event::Prev) { cur.saturating_sub(1).max(1) } else { (cur + 1).min(PAGE_COUNT) };
                    let mut s = String::new();
                    let _ = write!(s, "{n}");
                    self.screen = Screen::GoToPage { digits: s };
                    Action::Redraw { full: false }
                }
                Event::Select => {
                    let page = digits.parse::<u16>().unwrap_or(0);
                    self.screen = Screen::Reading;
                    if (1..=PAGE_COUNT).contains(&page) {
                        self.note_jump(page);
                        let a = self.go_to(page);
                        if a == Action::Save { a } else { Action::Redraw { full: true } }
                    } else {
                        Action::Redraw { full: true }
                    }
                }
                Event::Back | Event::Menu => {
                    if digits.is_empty() {
                        self.screen = Screen::Reading;
                        Action::Redraw { full: true }
                    } else {
                        digits.pop();
                        self.screen = Screen::GoToPage { digits };
                        Action::Redraw { full: false }
                    }
                }
                // A tap outside the keypad (the platform maps keypad taps to
                // digits / select / back first) or a swipe leaves the screen.
                Event::Tap { .. } | Event::Swipe { .. } => self.back_to_reading(),
                _ => Action::None,
            },
            Screen::SurahList { cursor } => self.handle_list(ev, cursor, idx.surah_count(), |app, i| {
                let page = idx.surah(i + 1).map(|s| s.first_page).unwrap_or(1);
                app.jump(page)
            }, |c| Screen::SurahList { cursor: c }),
            Screen::JuzList { cursor } => self.handle_list(ev, cursor, idx.juz_count(), |app, i| {
                let page = idx.juz(i + 1).map(|j| j.first_page).unwrap_or(0);
                if page == 0 { Action::None } else { app.jump(page) }
            }, |c| Screen::JuzList { cursor: c }),
            Screen::Bookmarks { cursor } => {
                let n = self.state.bookmarks.len() as u16;
                self.handle_list(ev, cursor, n, |app, i| {
                    let page = app.state.bookmarks[i as usize];
                    app.jump(page)
                }, |c| Screen::Bookmarks { cursor: c })
            }
            Screen::Settings { cursor } => match ev {
                Event::Up | Event::Prev => {
                    let n = self.settings_len();
                    self.screen = Screen::Settings { cursor: (cursor + n - 1) % n };
                    Action::Redraw { full: false }
                }
                Event::Down | Event::Next => {
                    let n = self.settings_len();
                    self.screen = Screen::Settings { cursor: (cursor + 1) % n };
                    Action::Redraw { full: false }
                }
                Event::Tap { x, y } => match self.list_tap(cursor as u16, self.settings_len() as u16, x, y) {
                    ListTap::Row(i) => {
                        self.screen = Screen::Settings { cursor: i as u8 };
                        self.set_slider(i as u8, x, y)
                    }
                    ListTap::Page(to) => {
                        self.screen = Screen::Settings { cursor: to as u8 };
                        Action::Redraw { full: false }
                    }
                    ListTap::Title => self.back_to_menu(MenuId::Settings),
                    ListTap::Empty => Action::None,
                },
                Event::Select => self.cycle_setting(cursor),
                Event::Back | Event::Menu | Event::Swipe { .. } => self.back_to_menu(MenuId::Settings),
                _ => Action::None,
            },
            // Handled by handle_extra above.
            _ => Action::None,
        }
    }

    fn open_menu(&mut self) -> Action {
        self.card = 0;
        self.screen = Screen::Menu { cursor: 0 };
        Action::Redraw { full: false }
    }

    fn on_card(&self, cursor: u8) -> bool {
        self.menu().get(cursor as usize).is_some_and(|(id, _)| *id == MenuId::Places)
    }

    /// Leave any navigation screen for the page with a clean full refresh.
    fn back_to_reading(&mut self) -> Action {
        self.screen = Screen::Reading;
        Action::Redraw { full: true }
    }

    fn jump(&mut self, page: u16) -> Action {
        self.screen = Screen::Reading;
        self.state.settings.view = match self.state.settings.view {
            View::Full => View::Full,
            _ => View::TopHalf,
        };
        self.note_jump(page);
        let a = self.go_to(page);
        if a == Action::Save { a } else { Action::Redraw { full: true } }
    }

    fn handle_list(
        &mut self,
        ev: Event,
        cursor: u16,
        len: u16,
        activate: impl Fn(&mut App, u16) -> Action,
        mk: impl Fn(u16) -> Screen,
    ) -> Action {
        if len == 0 {
            if matches!(ev, Event::Back | Event::Menu | Event::Select | Event::Tap { .. } | Event::Swipe { .. }) {
                return self.back_to_reading();
            }
            return Action::None;
        }
        match ev {
            Event::Up | Event::Prev => {
                self.screen = mk((cursor + len - 1) % len);
                Action::Redraw { full: false }
            }
            Event::Down | Event::Next => {
                self.screen = mk((cursor + 1) % len);
                Action::Redraw { full: false }
            }
            // Page through the list: horizontal or vertical swipe, or the
            // footer band (left half = previous page, right half = next).
            Event::Swipe { dx } => {
                self.screen = mk(list_page(cursor, len, dx < 0, self.rows()));
                Action::Redraw { full: false }
            }
            Event::Scroll { forward } => {
                self.screen = mk(list_page(cursor, len, forward, self.rows()));
                Action::Redraw { full: false }
            }
            Event::Tap { x, y } => {
                let rows = self.rows();
                let first = cursor - cursor % rows;
                let row = self.row_at(y);
                if row == u16::MAX {
                    // Title band.
                    return self.back_to_reading();
                }
                if row >= rows {
                    if len <= rows {
                        return Action::None;
                    }
                    self.screen = mk(list_page(cursor, len, x >= self.base().width as u16 / 2, rows));
                    return Action::Redraw { full: false };
                }
                let i = first.saturating_add(row);
                if i < len {
                    activate(self, i)
                } else {
                    Action::None
                }
            }
            Event::Select => activate(self, cursor),
            Event::Back | Event::Menu => self.back_to_reading(),
            Event::Digit(d) => {
                let mut digits = String::new();
                let _ = write!(digits, "{d}");
                self.screen = Screen::GoToPage { digits };
                Action::Redraw { full: false }
            }
            _ => Action::None,
        }
    }

    /// Open menu row `item`: the place on the places card, a list or a
    /// settings screen, the bookmark toggle or the line zoom.
    fn activate_menu(&mut self, item: u8, idx: &PackIndex<'_>) -> Action {
        let Some(&(id, _)) = self.menu().get(item as usize) else { return Action::None };
        match id {
            MenuId::Places => {
                let Some(&page) = self.places().get(self.card_place()) else { return Action::None };
                return self.jump(page);
            }
            MenuId::GoTo => self.screen = Screen::GoToPage { digits: String::new() },
            MenuId::Surah => {
                // Start the cursor on the surah containing the current page.
                let cur = (1..=idx.surah_count()).rev().find(|&s| idx.surah(s).map(|r| r.first_page <= self.state.page).unwrap_or(false)).unwrap_or(1);
                self.screen = Screen::SurahList { cursor: cur - 1 };
            }
            MenuId::Juz => {
                let cur = (1..=idx.juz_count()).rev().find(|&j| idx.juz(j).map(|r| r.first_page != 0 && r.first_page <= self.state.page).unwrap_or(false)).unwrap_or(1);
                self.screen = Screen::JuzList { cursor: cur - 1 };
            }
            MenuId::Bookmarks => self.screen = Screen::Bookmarks { cursor: 0 },
            MenuId::Hifz => self.screen = self.hifz_entry(),
            MenuId::Progress => self.screen = Screen::Progress { cursor: 0 },
            MenuId::Settings => self.screen = Screen::Settings { cursor: 0 },
            MenuId::Clock => self.screen = Screen::ClockSettings { cursor: 0 },
            MenuId::Network => self.screen = Screen::Network { cursor: 0 },
            MenuId::Bookmark => {
                self.screen = Screen::Reading;
                return self.toggle_bookmark();
            }
            MenuId::Zoom => {
                self.screen = Screen::Reading;
                self.zoom = match self.zoom {
                    Some(_) => None,
                    None => Some(Zoom { line: self.layout_config().first_line, forward: true }),
                };
                return Action::Redraw { full: true };
            }
        }
        Action::Redraw { full: false }
    }

    /// Act on Settings row `item`: step its value to the next one (saved),
    /// or open the gray test.
    fn cycle_setting(&mut self, item: u8) -> Action {
        let Some(&(id, _)) = self.settings().get(item as usize) else { return Action::None };
        if id == SettingId::GrayTest {
            self.screen = Screen::GrayTest;
            return Action::Redraw { full: true };
        }
        let s = &mut self.state.settings;
        match id {
            SettingId::GrayTest => {}
            SettingId::View => s.view = match s.view { View::Full => View::TopHalf, _ => View::Full },
            SettingId::Mode => s.mode = match s.mode { Mode::Mushaf => Mode::Reflow, Mode::Reflow => Mode::Mushaf },
            SettingId::Sideways => {
                s.sideways = match s.sideways { Sideways::Off => Sideways::Left, Sideways::Left => Sideways::Right, Sideways::Right => Sideways::Off };
                s.third = 0;
            }
            SettingId::Rendering => s.onebit = !s.onebit,
            SettingId::Dark => s.dark = !s.dark,
            SettingId::Direction => s.swap_direction = !s.swap_direction,
            SettingId::FullRefresh => s.full_refresh_every = match s.full_refresh_every { 1 => 3, 3 => 6, 6 => 12, _ => 1 },
            SettingId::FrontLight => s.brightness = (s.brightness / 10 * 10 + 10) % 110,
            SettingId::Warmth => s.warmth = (s.warmth / 10 * 10 + 10) % 110,
            SettingId::Frame => s.frame = match s.frame { Frame::Off => Frame::Plain, Frame::Plain => Frame::Ornate, Frame::Ornate => Frame::Off },
            SettingId::HeaderProgress => s.header_progress = match s.header_progress { HeaderProgress::Surah => HeaderProgress::Juz, HeaderProgress::Juz => HeaderProgress::Goal, HeaderProgress::Goal => HeaderProgress::Off, HeaderProgress::Off => HeaderProgress::Surah },
            SettingId::Ink => s.ink = match s.ink { Ink::Normal => Ink::Dark, Ink::Dark => Ink::Bold, Ink::Bold => Ink::Normal },
        }
        Action::Save
    }

    /// The template with the bezel insets folded into the margins: what the
    /// list screens (menu, lists, settings) lay themselves out in.
    fn ui_cfg(&self) -> LayoutConfig {
        let mut c = self.base();
        c.margin_left += c.inset_left;
        c.margin_right += c.inset_right;
        c.margin_top += c.inset_top;
        c.margin_bottom += c.inset_bottom;
        c
    }

    /// Slider track (x0, x1) of a settings row, shared by drawing and taps.
    fn slider_track(&self) -> (i32, i32) {
        let c = self.ui_cfg();
        let x = c.margin_left as i32;
        let w = (c.width - c.margin_left - c.margin_right) as i32;
        // Past the longest label ("Front light" at the UI zoom), up to the value.
        (if self.row_h() >= 58.0 { x + 18 } else { x + w * 52 / 100 }, x + w - 18 - 62)
    }

    fn is_slider(id: SettingId) -> bool {
        matches!(id, SettingId::FrontLight | SettingId::Warmth)
    }

    /// A tap on a slider row sets the value from the finger's x position,
    /// in steps of five; off the track the row cycles like any other.
    fn set_slider(&mut self, item: u8, x: u16, y: u16) -> Action {
        let Some(&(id, _)) = self.settings().get(item as usize) else { return Action::None };
        let (x0, x1) = self.slider_track();
        let x = x as i32;
        // A tall row has its label on top and the track under it (starting
        // at the label's x): only the lower part, from below the label, is
        // the track's.
        let h = self.row_h();
        let row = item as u16 % self.rows(); // its row on the page shown
        let top = self.ui_cfg().margin_top as f32 + h * (1.2 + row as f32);
        let on_label = h >= 58.0 && (y as f32 - top) < 8.0 + 7.0 * UI_ZOOM as f32;
        // A little slack around the track for the hit test; the value itself
        // comes from the real track so the knob lands under the finger.
        if !Self::is_slider(id) || on_label || x < x0 - 8 || x > x1 + 8 {
            return self.cycle_setting(item);
        }
        let v = ((x - x0) * 100 / (x1 - x0).max(1)).clamp(0, 100);
        let v = ((v + 2) / 5 * 5) as u8;
        let s = &mut self.state.settings;
        match id {
            SettingId::FrontLight => s.brightness = v,
            SettingId::Warmth => s.warmth = v,
            _ => {}
        }
        Action::Save
    }

    /// A tap on a list of `len` rows shown a page at a time, the page
    /// holding `cursor`: the title band, an entry (its index in the list),
    /// the footer turning the page (the new cursor), or empty space.
    fn list_tap(&self, cursor: u16, len: u16, x: u16, y: u16) -> ListTap {
        let (row, rows) = (self.row_at(y), self.rows());
        if row == u16::MAX {
            return ListTap::Title;
        }
        let first = cursor - cursor % rows;
        if row < rows {
            if first + row < len { ListTap::Row(first + row) } else { ListTap::Empty }
        } else if len > rows {
            ListTap::Page(list_page(cursor, len, x >= self.base().width as u16 / 2, rows))
        } else {
            ListTap::Empty
        }
    }

    fn row_at(&self, y: u16) -> u16 {
        let top = self.ui_cfg().margin_top as f32 + self.row_h() * 1.2; // title row
        let r = (y as f32 - top) / self.row_h();
        if r < 0.0 { u16::MAX } else { r as u16 }
    }

    /// Title band (1.2 rows), `rows()` rows, and a footer row for list paging.
    fn row_h(&self) -> f32 {
        let c = self.ui_cfg();
        (c.height - c.margin_top - c.margin_bottom) as f32 / (self.rows() as f32 + 2.2)
    }

    // ----------------------------------------------------------------- render

    /// Draw the current screen into `canvas` (coverage).
    pub fn render(
        &self,
        idx: &PackIndex<'_>,
        page: Option<&PageData<'_>>,
        fonts: &dyn FontSource,
        canvas: &mut Canvas,
        cache: &mut GlyphCache,
    ) -> Result<(), LayoutError> {
        canvas.clear();
        cache.set_bold(self.state.settings.ink == Ink::Bold);
        if self.render_extra(fonts, canvas, cache) || self.render_hifz(idx, fonts, canvas, cache) {
            return Ok(());
        }
        match &self.screen {
            Screen::Reading => {
                // All of it at once, on the canvas cleared above.
                self.draw_reading(&mut reading::Drawing::cleared(), idx, page, fonts, canvas, cache, &mut || false)?;
            }
            Screen::Menu { cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Menu");
                let menu = self.menu();
                ui.page(*cursor as u16, menu.len() as u16);
                // The card is the menu's first entry: on the first page only.
                if self.card_rows() > 0 && !ui.hidden(0) {
                    let (x, y, w, h) = self.card_rect();
                    ui.canvas.stroke_rounded_rect(x, y, w, h, 6, 1, 255);
                }
                for (i, (id, label)) in menu.iter().copied().enumerate() {
                    let r = i as u16;
                    if ui.hidden(r) {
                        continue;
                    }
                    match id {
                        MenuId::Places => {
                            ui.places_card(idx, i as u8 == *cursor);
                            continue;
                        }
                        _ => {}
                    }
                    ui.preference_outline(r, i as u8 == *cursor);
                    let label: &str = match id {
                        MenuId::Bookmark => {
                            if self.is_bookmarked() {
                                "Remove bookmark"
                            } else {
                                "Add bookmark"
                            }
                        }
                        MenuId::Zoom if self.zoom.is_some() => "Stop zooming",
                        _ => label,
                    };
                    ui.menu_row(r, label, id == MenuId::Network && self.known_update().is_some());
                }
                let hint = if self.caps.buttons_only { "Select to open. Back to reading." } else { "Tap to open. Back to reading." };
                ui.notes(menu.len() as u16, &[hint]);
            }
            Screen::GoToPage { digits } => {
                {
                    let mut ui = Ui::new(self, fonts, canvas, cache);
                    ui.title("Go to page");
                    ui.keypad();
                }
                let n: u32 = digits.parse().unwrap_or(0);
                let base = self.base();
                let cx = base.width as f32 / 2.0;
                let cy = base.height as f32 * 0.3;
                canvas.stroke_rect((cx - 100.0) as i32, (cy - 50.0) as i32, 200, 80, 2, 255);
                if !digits.is_empty() {
                    self.draw_number(fonts, canvas, cache, n, cx, cy + 12.0, 44.0, 1);
                }
            }
            Screen::SurahList { cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Surah");
                let rows = self.rows();
                let first = cursor - cursor % rows;
                for r in 0..rows {
                    let i = first + r;
                    if i >= idx.surah_count() {
                        break;
                    }
                    let s = idx.surah(i + 1).map_err(LayoutError::Pack)?;
                    ui.row(r, i == *cursor);
                    ui.surah_row(r, s.name_glyph, s.id as u32, s.first_page as u32);
                }
                ui.footer(first, idx.surah_count());
            }
            Screen::JuzList { cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Juz");
                let rows = self.rows();
                let first = cursor - cursor % rows;
                for r in 0..rows {
                    let i = first + r;
                    if i >= idx.juz_count() {
                        break;
                    }
                    let j = idx.juz(i + 1).map_err(LayoutError::Pack)?;
                    ui.row(r, i == *cursor);
                    let mut label = String::new();
                    let _ = write!(label, "Juz {}", j.id);
                    let mut value = String::new();
                    let _ = write!(value, "page {}", j.first_page);
                    ui.label_row(r, &label, Some(&value));
                }
                ui.footer(first, idx.juz_count());
            }
            Screen::Bookmarks { cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Bookmarks");
                if self.state.bookmarks.is_empty() {
                    ui.label_row(0, "No bookmarks yet", None);
                }
                let rows = self.rows();
                let first = cursor - cursor % rows;
                for r in 0..rows {
                    let i = first + r;
                    if i as usize >= self.state.bookmarks.len() {
                        break;
                    }
                    let page = self.state.bookmarks[i as usize];
                    let surah = surah_of_page(idx, page);
                    let name_glyph = idx.surah(surah).map(|s| s.name_glyph).unwrap_or(0);
                    ui.row(r, i == *cursor);
                    ui.surah_row(r, name_glyph, i as u32 + 1, page as u32);
                }
                ui.footer(first, self.state.bookmarks.len() as u16);
            }
            Screen::Settings { cursor } => {
                let mut ui = Ui::new(self, fonts, canvas, cache);
                ui.title("Reading settings");
                let s = &self.state.settings;
                let mut every = String::new();
                let _ = write!(every, "{} pages", s.full_refresh_every);
                let mut bright = String::new();
                let _ = write!(bright, "{}%", s.brightness);
                let mut warm = String::new();
                let _ = write!(warm, "{}%", s.warmth);
                let value = |id: SettingId| -> &str {
                    match id {
                        SettingId::Sideways => match s.sideways { Sideways::Off => "off", Sideways::Left => "turned left", Sideways::Right => "turned right" },
                        SettingId::View => match s.view { View::Full => "full page", _ => "half page" },
                        SettingId::Mode => match s.mode { Mode::Mushaf => "mushaf", Mode::Reflow => "reflow" },
                        SettingId::Rendering => if s.onebit { "Black & white" } else { "Smooth grayscale" },
                        SettingId::Dark => if s.dark { "on" } else { "off" },
                        SettingId::Direction => if s.swap_direction { "swapped" } else { "normal" },
                        SettingId::FullRefresh => &every,
                        SettingId::FrontLight => &bright,
                        SettingId::Warmth => &warm,
                        SettingId::Frame => match s.frame { Frame::Off => "off", Frame::Plain => "plain", Frame::Ornate => "ornate" },
                        SettingId::HeaderProgress => match s.header_progress { HeaderProgress::Surah => "surah", HeaderProgress::Juz => "juz", HeaderProgress::Goal => "daily goal", HeaderProgress::Off => "off" },
                        SettingId::Ink => match s.ink { Ink::Normal => "normal", Ink::Dark => "dark", Ink::Bold => "bold" },
                        SettingId::GrayTest => "measure the panel's grays",
                    }
                };
                let len = self.settings_len() as u16;
                ui.page(*cursor as u16, len);
                for (i, (id, label)) in self.settings().into_iter().enumerate() {
                    let r = i as u16;
                    ui.preference_outline(r, i as u8 == *cursor);
                    match id {
                        SettingId::FrontLight => ui.slider_row(r, label, s.brightness),
                        SettingId::Warmth => ui.slider_row(r, label, s.warmth),
                        _ => ui.preference_row(r, label, value(id)),
                    }
                }
                let hint = if self.caps.buttons_only { "Select to change. Back for menu." } else { "Tap to change. Changes save automatically." };
                if ui.paged() || len < self.rows() {
                    ui.notes(len, &[hint]);
                }
            }
            Screen::Progress { cursor } => self.render_progress_list(*cursor, fonts, canvas, cache),
            Screen::Goal { cursor } => self.render_goal_list(*cursor, fonts, canvas, cache),
            Screen::ProgressView { celebrate } => self.render_progress_view(idx, canvas, *celebrate),
            Screen::KhatamEnd { seed, step, .. } => self.render_khatam_end(idx, fonts, canvas, cache, *seed, *step),
            // Drawn by render_extra above.
            Screen::ClockSettings { .. }
            | Screen::Zones { .. }
            | Screen::Network { .. }
            | Screen::WifiList { .. }
            | Screen::Keyboard(_)
            | Screen::Working { .. }
            | Screen::Notice { .. }
            | Screen::Confirm { .. }
            | Screen::ClockPreview
            | Screen::GrayTest => {}
            // Drawn by render_hifz above.
            Screen::Hifz { .. }
            | Screen::HifzMap
            | Screen::HifzSurahs { .. }
            | Screen::HifzItem { .. }
            | Screen::HifzLesson { .. }
                | Screen::HifzLessonPick { .. }
            | Screen::HifzGoal { .. }
            | Screen::HifzKnown { .. }
            | Screen::HifzGrade { .. }
            | Screen::HifzStamp { .. }
            | Screen::HifzCelebrate { .. }
            | Screen::HifzDone
            | Screen::HifzRewards { .. }
            | Screen::HifzSetup { .. }
            | Screen::HifzTarget { .. } => {}
        }
        Ok(())
    }

    /// Running header like the printed Mushaf's: juz on the left, surah name
    /// (Latin + calligraphic glyph) on the right, for the page's first ayah.
    fn draw_running_header(&self, idx: &PackIndex<'_>, page: &PageData<'_>, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache, cfg: &LayoutConfig) {
        let Some(first_ayah) = (0..page.glyph_count()).filter_map(|i| page.glyph(i).ok()).map(|g| g.ayah).find(|&a| a != NO_AYAH) else {
            return;
        };
        let surah = idx.ayah_idx(first_ayah).map(|a| a.surah as u16).unwrap_or(0);
        let juz = (1..=idx.juz_count()).rev().find(|&j| idx.juz(j).map(|r| r.first_ayah <= first_ayah).unwrap_or(false)).unwrap_or(1);
        let zoom = 2;
        let text_h = 7 * zoom as i32;
        let frame = self.frame();
        // In the ornate frame the header sits in the top ornament band (surah
        // on the left, juz on the right, each in a cartouche that interrupts
        // the ornament); otherwise in the header band above the text.
        let band = frame.band(cfg.width - cfg.inset_left - cfg.inset_right);
        let (band_top, band_h) = match band {
            Some((gap, b)) => (cfg.inset_top as i32 + gap - 3, b + 6),
            None => (cfg.margin_top as i32, cfg.header_h as i32),
        };
        let ty = band_top + (band_h - text_h) / 2 - 2;
        let left = cfg.margin_left as i32;
        let right = (cfg.width - cfg.margin_right) as i32;
        let cartouche = |canvas: &mut Canvas, x0: i32, x1: i32| {
            canvas.fill_rect(x0 - 10, band_top, x1 - x0 + 20, band_h, 0);
            canvas.stroke_rounded_rect(x0 - 10, band_top, x1 - x0 + 20, band_h, band_h / 2, 2, 255);
        };

        let Ok(s) = idx.surah(surah) else { return };
        let mut juz_label = String::new();
        let _ = write!(juz_label, "Juz {juz}");
        let juz_w = crate::uifont::text_width(&juz_label, zoom) as i32;
        let name_w = crate::uifont::text_width(&s.name, zoom) as i32;
        // Calligraphic surah name glyph: size, advance and vertical placement.
        let glyph = fonts.face(quran_pack::FONT_ID_SURAH_NAMES).filter(|_| s.name_glyph != 0).map(|face| {
            let gid = GlyphId(s.name_glyph);
            let (ink_h, y_mid) = face
                .glyph_bounding_box(gid)
                .map(|b| ((b.y_max - b.y_min) as f32, (b.y_max + b.y_min) as f32 / 2.0))
                .unwrap_or((face.units_per_em() as f32, 0.0));
            let scale = (band_h as f32 - 10.0) / ink_h;
            let adv = face.glyph_hor_advance(gid).unwrap_or(0) as f32 * scale;
            let y = band_top as f32 + band_h as f32 / 2.0 - 2.0 + y_mid * scale;
            (face, scale, adv, y)
        });
        let glyph_w = glyph.as_ref().map(|g| g.2 as i32 + 10).unwrap_or(0);

        if band.is_some() {
            // Surah (Latin name, then the glyph) on the left; juz on the right.
            let x0 = left + 6;
            let x1 = x0 + name_w + glyph_w;
            cartouche(canvas, x0, x1);
            crate::uifont::draw_text(canvas, &s.name, x0, ty, zoom, 255);
            if let Some((face, scale, _adv, y)) = glyph {
                cache.draw(canvas, face, quran_pack::FONT_ID_SURAH_NAMES, s.name_glyph, scale, (x0 + name_w + 10) as f32, y);
            }
            let jx = right - 6 - juz_w;
            cartouche(canvas, jx, jx + juz_w);
            crate::uifont::draw_text(canvas, &juz_label, jx, ty, zoom, 255);
        } else {
            crate::uifont::draw_text(canvas, &juz_label, left, ty, zoom, 255);
            let mut pen = right;
            if let Some((face, scale, adv, y)) = glyph {
                cache.draw(canvas, face, quran_pack::FONT_ID_SURAH_NAMES, s.name_glyph, scale, pen as f32 - adv, y);
                pen -= adv as i32 + 10;
            }
            crate::uifont::draw_text(canvas, &s.name, pen - name_w, ty, zoom, 255);
            let mid = band_top + band_h / 2 - 2;
            let surah_span = || span_pages(idx.surah(surah).ok().map(|x| x.first_page), if surah < idx.surah_count() { idx.surah(surah + 1).ok().map(|x| x.first_page) } else { Some(idx.page_count() + 1) }, self.state.page);
            let left_label = |(done, total, left): (u16, u16, u16)| (format!("{left} {} left", if left == 1 { "page" } else { "pages" }), done + 1, total);
            // (label, part of the bar filled, out of)
            let bar = match self.state.settings.header_progress {
                HeaderProgress::Surah => surah_span().map(left_label),
                HeaderProgress::Juz => span_pages(idx.juz(juz).ok().map(|x| x.first_page), if juz < idx.juz_count() { idx.juz(juz + 1).ok().map(|x| x.first_page) } else { Some(idx.page_count() + 1) }, self.state.page).map(left_label),
                HeaderProgress::Goal => match self.header_goal() {
                    Some((done, goal)) => Some((goal_label(done, goal), done, goal)),
                    None => surah_span().map(left_label),
                },
                HeaderProgress::Off => None,
            };
            if let Some((label, part, of)) = bar {
                draw_header_progress(canvas, &label, (part, of), self.state.settings.header_progress == HeaderProgress::Juz, left + juz_w, pen - name_w, mid);
            }
        }
    }

    /// Draw a decimal number using the HAFS font's Latin digits. `align`:
    /// 0 = left edge at x, 1 = centred on x, 2 = right edge at x.
    fn draw_number(&self, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache, n: u32, x: f32, baseline: f32, em_px: f32, align: u8) {
        let Some(face) = fonts.face(quran_pack::FONT_ID_HAFS) else { return };
        let scale = em_px / face.units_per_em() as f32;
        let mut digits: Vec<u8> = Vec::new();
        let mut v = n;
        loop {
            digits.push((v % 10) as u8);
            v /= 10;
            if v == 0 {
                break;
            }
        }
        digits.reverse();
        let glyphs: Vec<(u16, f32)> = digits
            .iter()
            .filter_map(|d| face.glyph_index((b'0' + d) as char))
            .map(|g| (g.0, face.glyph_hor_advance(g).unwrap_or(0) as f32 * scale))
            .collect();
        let width: f32 = glyphs.iter().map(|g| g.1).sum();
        let mut pen = match align { 0 => x, 1 => x - width / 2.0, _ => x - width };
        for (gid, adv) in glyphs {
            cache.draw(canvas, face, quran_pack::FONT_ID_HAFS, gid, scale, pen, baseline);
            pen += adv;
        }
    }
}

/// How far the reader is through a surah or juz that starts on page
/// `first`, the next one starting on `next` (one past the last page for the
/// last): (pages turned since `first`, its pages in all, pages to turn until
/// `next`). None when the next one begins on this page (nothing left to
/// count).
fn span_pages(first: Option<u16>, next: Option<u16>, page: u16) -> Option<(u16, u16, u16)> {
    let (first, next) = (first?, next?);
    if first == 0 || page < first || next <= page {
        return None;
    }
    Some((page - first, (next - first).max(1), next - page))
}

/// The daily-goal bar's label: the khatam's pages read today out of the
/// goal, or that the goal is met (and by how much it is passed).
fn goal_label(done: u16, goal: u16) -> String {
    if done > goal {
        format!("goal met, +{}", done - goal)
    } else if done == goal {
        String::from("goal met")
    } else {
        format!("{done} of {goal} today")
    }
}

/// The running header's progress bar, centred in
/// the empty stretch between the juz (ending at `x0`) and the surah name
/// (starting at `x1`), on the header's midline `mid`: a short hairline with
/// `part` of `of` drawn thicker, and its `label` ("N pages left" until the
/// next surah or juz, the day's pages out of the goal). The
/// bar sits on the side of what it measures (`at_juz`: the juz's, else the
/// surah name's) and fills from that side. Drawn in black (a gray would
/// fade in a moment after every turn); the label is dropped when the
/// stretch is too narrow, and everything when even the bar does not fit.
fn draw_header_progress(canvas: &mut Canvas, label: &str, (part, of): (u16, u16), at_juz: bool, x0: i32, x1: i32, mid: i32) {
    const PAD: i32 = 18; // clear of the juz and the name
    const BAR_MIN: i32 = 28;
    const BAR_MAX: i32 = 64;
    const GAP: i32 = 7;
    const SIZE: f32 = 11.0; // label box height, px
    let room = x1 - x0 - 2 * PAD;
    if room < BAR_MIN {
        return;
    }
    let label_w = crate::raster::ceil_i32(crate::uifont::text_width_px(label, SIZE));
    let show_label = room >= BAR_MIN + GAP + label_w;
    let bar_w = if show_label { (room - GAP - label_w).min(BAR_MAX) } else { room.min(BAR_MAX) };
    let w = bar_w + if show_label { GAP + label_w } else { 0 };
    let gx = x0 + PAD + (room - w) / 2;
    let (bx, lx) = if at_juz { (gx, gx + bar_w + GAP) } else { (gx + w - bar_w, gx) };
    if show_label {
        crate::uifont::draw_text_px(canvas, label, lx as f32, mid as f32 - SIZE / 2.0 - 1.0, SIZE, 255);
    }
    // Track: 1 px; the part read (for a surah or juz this page included,
    // so a first page already shows a mark): 3 px.
    canvas.fill_rect(bx, mid, bar_w, 1, 255);
    if part > 0 {
        let read = (part as i32 * bar_w / of.max(1) as i32).clamp(3, bar_w);
        canvas.fill_rect(if at_juz { bx } else { bx + bar_w - read }, mid - 1, read, 3, 255);
    }
}

/// The surah being read on `page`: the last one that starts on or before it.
fn surah_of_page(idx: &PackIndex<'_>, page: u16) -> u16 {
    (1..=idx.surah_count()).rev().find(|&s| idx.surah(s).map(|x| x.first_page <= page).unwrap_or(false)).unwrap_or(1)
}

/// First index of the previous / next page of a list, wrapping around.
fn list_page(cursor: u16, len: u16, forward: bool, rows: u16) -> u16 {
    let first = cursor - cursor % rows;
    if forward {
        if first + rows < len { first + rows } else { 0 }
    } else if first == 0 {
        (len - 1) - (len - 1) % rows
    } else {
        first - rows
    }
}

/// Where a tap on a paged list landed: see [`App::list_tap`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ListTap {
    Title,
    Row(u16),
    Page(u16),
    Empty,
}

/// Small helper for list screens.
struct Ui<'a> {
    app: &'a App,
    fonts: &'a dyn FontSource,
    canvas: &'a mut Canvas,
    cache: &'a mut GlyphCache,
    row_h: f32,
    top: f32,
    /// `app.ui_cfg()`: margins measured from the visible edge.
    cfg: LayoutConfig,
    /// Set by [`Ui::page`]: the list's length (0: not paged) and its first
    /// row shown. Row numbers given to the drawers are then the list's;
    /// rows off the page are not drawn.
    len: u16,
    first: u16,
}

impl<'a> Ui<'a> {
    fn new(app: &'a App, fonts: &'a dyn FontSource, canvas: &'a mut Canvas, cache: &'a mut GlyphCache) -> Self {
        let cfg = app.ui_cfg();
        let row_h = app.row_h();
        let top = cfg.margin_top as f32 + row_h * 1.2;
        Ui { app, fonts, canvas, cache, row_h, top, cfg, len: 0, first: 0 }
    }

    /// Show the page of a `len`-row list that holds `cursor`, when the list
    /// has more rows than the screen; the notes then give way to the
    /// paging footer (on the last page they fill what room is left).
    fn page(&mut self, cursor: u16, len: u16) {
        let rows = self.app.rows();
        if len > rows {
            (self.len, self.first) = (len, cursor - cursor % rows);
        }
    }

    fn paged(&self) -> bool {
        self.len > 0
    }

    /// List row `r` is off the page shown.
    fn hidden(&self, r: u16) -> bool {
        self.paged() && (r < self.first || r >= self.first + self.app.rows())
    }

    /// Label on the left, a slider on the right: track, filled part up to
    /// the value, a knob, and the percentage.
    fn slider_row(&mut self, r: u16, label: &str, pct: u8) {
        if self.hidden(r) {
            return;
        }
        let (x, y, w, h) = self.row_rect(r);
        let tall = self.row_h >= 58.0;
        let ty = if tall { y + 8 } else { y + h / 2 - 10 };
        crate::uifont::draw_text(self.canvas, label, x + 18, ty, if tall { UI_ZOOM } else { UI_ZOOM - 1 }, 255);
        let (x0, x1) = self.app.slider_track();
        let mid = if tall { y + h - 18 } else { y + h / 2 };
        let pos = x0 + (x1 - x0) * pct.min(100) as i32 / 100;
        // Track: a thin outline, filled up to the knob.
        self.canvas.stroke_rect(x0, mid - 4, x1 - x0, 8, 1, 255);
        if pos > x0 {
            self.canvas.fill_rect(x0, mid - 4, pos - x0, 8, 255);
        }
        // Knob: a filled rounded block.
        self.canvas.fill_rect(pos - 6, mid - 12, 12, 24, 0);
        self.canvas.stroke_rounded_rect(pos - 6, mid - 12, 12, 24, 4, 2, 255);
        self.canvas.fill_rect(pos - 3, mid - 9, 6, 18, 255);
        let small = UI_ZOOM - 1;
        let mut v = String::new();
        let _ = write!(v, "{}%", pct);
        let vw = crate::uifont::text_width(&v, small) as i32;
        crate::uifont::draw_text(self.canvas, &v, x + w - 14 - vw, mid - (7 * small as i32) / 2, small, 255);
    }

    fn title(&mut self, text: &str) {
        let cx = self.cfg.width as i32 / 2;
        let y = (self.top - self.row_h * 0.85) as i32;
        // Tapping anywhere in this band goes back (touch-only devices).
        let small = UI_ZOOM - 1;
        let back_x = self.cfg.margin_left as i32 + 14;
        crate::uifont::draw_text(self.canvas, "< BACK", back_x, y + (7 * (UI_ZOOM - small)) as i32 / 2, small, 200);
        // Centred, unless that runs into "< BACK": then centred in the room
        // to its right, and smaller if it still does not fit.
        let left = back_x + crate::uifont::text_width("< BACK", small) as i32 + 12;
        let right = (self.cfg.width - self.cfg.margin_right) as i32 - 8;
        let tw = crate::uifont::text_width(text, UI_ZOOM) as i32;
        if cx - tw / 2 >= left {
            crate::uifont::draw_text_centered(self.canvas, text, cx, y, UI_ZOOM, 255);
        } else if tw <= right - left {
            crate::uifont::draw_text_centered(self.canvas, text, (left + right) / 2, y, UI_ZOOM, 255);
        } else {
            let ty = y + (7 * (UI_ZOOM - small)) as i32 / 2;
            crate::uifont::draw_text_centered(self.canvas, text, (left + right) / 2, ty, small, 255);
        }
        self.canvas.fill_rect(self.cfg.margin_left as i32, (self.top - 2.0) as i32, (self.cfg.width - self.cfg.margin_left - self.cfg.margin_right) as i32, 2, 255);
    }

    /// Text label on the left and an optional value on the right.
    fn label_row(&mut self, r: u16, label: &str, value: Option<&str>) {
        if self.hidden(r) {
            return;
        }
        let (x, y, w, h) = self.row_rect(r);
        let ty = y + h / 2 - (7 * UI_ZOOM as i32) / 2;
        crate::uifont::draw_text(self.canvas, label, x + 14, ty, UI_ZOOM, 255);
        if let Some(v) = value {
            let vw = crate::uifont::text_width(v, UI_ZOOM) as i32;
            crate::uifont::draw_text(self.canvas, v, x + w - 14 - vw, ty, UI_ZOOM, 255);
        }
    }

    /// Preference cards keep labels and current values visually distinct.
    fn preference_outline(&mut self, r: u16, selected: bool) {
        if self.hidden(r) {
            return;
        }
        let (x, y, w, h) = self.row_rect(r);
        self.canvas.stroke_rounded_rect(x, y, w, h, 6, if selected { 2 } else { 1 }, 255);
        if selected {
            self.canvas.fill_rect(x + 5, y + 8, 3, h - 16, 255);
        }
    }

    /// Menu actions share the settings cards: a left-aligned label, centred
    /// vertically, with an optional UPDATE badge and a chevron.
    fn menu_row(&mut self, r: u16, label: &str, update: bool) {
        if self.hidden(r) {
            return;
        }
        let (x, y, w, h) = self.row_rect(r);
        let badge_w = if update { 82 } else { 0 };
        // The small size on short (sideways) rows, where the large one's
        // descenders would touch the card edge, and for long labels.
        let fits = crate::uifont::text_width(label, UI_ZOOM) as i32 <= w - 64 - badge_w;
        let size = if fits && h >= 44 { UI_ZOOM } else { UI_ZOOM - 1 };
        crate::uifont::draw_text(self.canvas, label, x + 18, y + (h - 7 * size as i32) / 2, size, 255);
        if update {
            let bx = x + w - 36 - badge_w;
            self.canvas.fill_rect(bx, y + h / 2 - 12, badge_w - 6, 24, 255);
            crate::uifont::draw_text(self.canvas, "UPDATE", bx + 3, y + h / 2 - 7, 2, 0);
        }
        crate::uifont::chevron(self.canvas, x + w - 20, y + h / 2, 7, true, 255);
    }

    fn preference_row(&mut self, r: u16, label: &str, value: &str) {
        self.value_row(r, label, value, true);
    }

    /// A label over its value; `chevron` for a row that opens a screen
    /// (a row stepped in place has none: its value says `< … >`).
    fn value_row(&mut self, r: u16, label: &str, value: &str, chevron: bool) {
        if self.hidden(r) {
            return;
        }
        let (x, y, w, h) = self.row_rect(r);
        let tall = self.row_h >= 58.0;
        let size = if tall { UI_ZOOM } else { UI_ZOOM - 1 };
        let ly = if tall { y + 8 } else { y + h / 2 - 7 };
        crate::uifont::draw_text(self.canvas, label, x + 18, ly, size, 255);
        let available = if tall { w - 64 } else { w - 64 - crate::uifont::text_width(label, size) as i32 - 16 };
        let text = crate::uifont::fit(value, 2, available);
        let vx = if tall { x + 18 } else { x + w - 36 - crate::uifont::text_width(&text, 2) as i32 };
        let vy = if tall { y + h - 22 } else { ly };
        crate::uifont::draw_text(self.canvas, &text, vx, vy, 2, 255);
        if chevron {
            crate::uifont::chevron(self.canvas, x + w - 20, y + h / 2, 7, true, 255);
        }
    }

    /// Paging controls under the rows, only when the list has more than one page.
    fn footer(&mut self, first: u16, len: u16) {
        let rows = self.app.rows();
        if len <= rows {
            return;
        }
        let (x, y, w, h) = self.screen_rect(rows);
        let small = UI_ZOOM - 1;
        let ty = y + h / 2 - (7 * small as i32) / 2;
        self.canvas.fill_rect(x, y - 2, w, 1, 255);
        crate::uifont::draw_text(self.canvas, "< PREV", x + 14, ty, small, 255);
        let next = "NEXT >";
        let nw = crate::uifont::text_width(next, small) as i32;
        crate::uifont::draw_text(self.canvas, next, x + w - 14 - nw, ty, small, 255);
        let pages = len.div_ceil(rows);
        let mut mid = String::new();
        let _ = write!(mid, "{} OF {}", first / rows + 1, pages);
        crate::uifont::draw_text_centered(self.canvas, &mid, x + w / 2, ty, small, 200);
    }

    /// List row `r`'s box, on the page shown.
    fn row_rect(&self, r: u16) -> (i32, i32, i32, i32) {
        self.screen_rect(r.saturating_sub(self.first))
    }

    /// The box of the `r`th row down the screen.
    fn screen_rect(&self, r: u16) -> (i32, i32, i32, i32) {
        let y = self.top + r as f32 * self.row_h;
        (self.cfg.margin_left as i32, y as i32 + 2, (self.cfg.width - self.cfg.margin_left - self.cfg.margin_right) as i32, self.row_h as i32 - 4)
    }

    /// Two recent places share the slider, with independent touch targets.
    fn places_card(&mut self, idx: &PackIndex<'_>, selected: bool) {
        let places = self.app.places();
        let (n, at, first) = (places.len(), self.app.card_place(), self.app.card_first());
        let (x, y, w, h) = self.app.card_rect();
        let count = n.min(2);
        let left = x + CARD_ARROW_W;
        let cell = (w - 2 * CARD_ARROW_W) / count as i32;
        if count == 2 {
            self.canvas.fill_rect(x + w / 2, y + 6, 1, h - 12, 255);
        }
        for slot in 0..count {
            let i = first + slot;
            let cx = left + slot as i32 * cell;
            // Short cards (sideways, ~34px) have no room for an inset focus
            // outline, so it runs along the card edge, clear of the text.
            let tall = h >= 50;
            if selected && i == at {
                let (oy, oh) = if tall { (y + 3, h - 6) } else { (y, h) };
                self.canvas.stroke_rounded_rect(cx + 2, oy, cell - 4, oh, 4, 2, 255);
            }
            let name = idx.surah(surah_of_page(idx, places[i])).map(|s| s.name).unwrap_or_default();
            let name = crate::uifont::fit(&name, 2, cell - 16);
            // Two 14px lines. Short cards fit them inside the 2px outline,
            // splitting the spare rows so the lines stay apart.
            let (top, bottom) = if tall {
                (y + 8, y + h - 22)
            } else {
                let spare = (h - 4 - 28).max(0) / 3;
                (y + 1 + spare, y + h - 17 - spare)
            };
            crate::uifont::draw_text_centered(self.canvas, &name, cx + cell / 2, top, 2, 255);
            let value = alloc::format!("P{} {}/{n}", places[i], i + 1);
            crate::uifont::draw_text_centered(self.canvas, &value, cx + cell / 2, bottom, 2, 255);
        }
        if at > 0 {
            crate::uifont::chevron(self.canvas, x + 24, y + h / 2, 10, false, 255);
        }
        if at + 1 < n {
            crate::uifont::chevron(self.canvas, x + w - 24, y + h / 2, 10, true, 255);
        }
    }

    fn row(&mut self, r: u16, selected: bool) {
        if self.hidden(r) {
            return;
        }
        let (x, y, w, h) = self.row_rect(r);
        if selected {
            self.canvas.stroke_rect(x, y, w, h, 3, 255);
        }
    }

    fn baseline(&self, r: u16) -> f32 {
        self.top + r as f32 * self.row_h + self.row_h * 0.7
    }

    /// Surah name glyph on the right, index number and page on the left.
    fn surah_row(&mut self, r: u16, name_glyph: u16, number: u32, page: u32) {
        let base = self.baseline(r);
        let right = (self.cfg.width - self.cfg.margin_right) as f32 - 12.0;
        if let Some(face) = self.fonts.face(quran_pack::FONT_ID_SURAH_NAMES) {
            if name_glyph != 0 {
                let gid = GlyphId(name_glyph);
                let (ink_h, y_mid) = face
                    .glyph_bounding_box(gid)
                    .map(|b| ((b.y_max - b.y_min) as f32, (b.y_max + b.y_min) as f32 / 2.0))
                    .unwrap_or((face.units_per_em() as f32, 0.0));
                let scale = self.row_h * 0.72 / ink_h;
                let adv = face.glyph_hor_advance(gid).unwrap_or(0) as f32 * scale;
                let y = base - self.row_h * 0.2 + y_mid * scale;
                self.cache.draw(self.canvas, face, quran_pack::FONT_ID_SURAH_NAMES, name_glyph, scale, right - adv, y);
            }
        }
        let left = (self.cfg.margin_left) as f32 + 12.0;
        self.app.draw_number(self.fonts, self.canvas, self.cache, number, left, base, self.row_h * 0.55, 0);
        self.app.draw_number(self.fonts, self.canvas, self.cache, page, left + 120.0, base, self.row_h * 0.55, 2);
    }

    /// Digit keypad for Go-to-page (tap targets 1..9, 0, back, OK).
    fn keypad(&mut self) {
        let (kx, ky, kw, kh) = self.app.keypad_rect();
        let cw = kw / 3;
        let ch = kh / 4;
        for r in 0..4 {
            for c in 0..3 {
                let x = kx + c * cw;
                let y = ky + r * ch;
                self.canvas.stroke_rect(x + 3, y + 3, cw - 6, ch - 6, 1, 255);
                let label = match (r, c) {
                    (3, 0) => None,            // back
                    (3, 1) => Some(0),
                    (3, 2) => None,            // ok
                    _ => Some((r * 3 + c + 1) as u32),
                };
                let base = (y + ch * 2 / 3) as f32;
                match label {
                    Some(n) => self.app.draw_number(self.fonts, self.canvas, self.cache, n, (x + cw / 2) as f32, base, ch as f32 * 0.45, 1),
                    None => crate::uifont::draw_text_centered(self.canvas, if c == 0 { "<" } else { "OK" }, x + cw / 2, y + ch / 2 - 10, UI_ZOOM, 255),
                }
            }
        }
    }
}

impl App {
    /// Keypad geometry (shared by render and tap handling).
    pub fn keypad_rect(&self) -> (i32, i32, i32, i32) {
        let base = self.base();
        let (w, h) = (base.width as i32, base.height as i32);
        (w / 2 - 150, h / 2, 300, h / 2 - 40)
    }

    /// Map a tap on the Go-to-page screen to a digit / back / ok event.
    pub fn keypad_event(&self, x: u16, y: u16) -> Option<Event> {
        let (kx, ky, kw, kh) = self.keypad_rect();
        let (x, y) = (x as i32, y as i32);
        if x < kx || y < ky || x >= kx + kw || y >= ky + kh {
            return None;
        }
        let c = (x - kx) / (kw / 3);
        let r = (y - ky) / (kh / 4);
        Some(match (r, c) {
            (3, 0) => Event::Back,
            (3, 1) => Event::Digit(0),
            (3, 2) => Event::Select,
            _ => Event::Digit((r * 3 + c + 1) as u8),
        })
    }

    /// Page whose glyph under (`x`, `y`) was tapped; `None` outside text.
    pub fn ayah_at(&self, page: &PageData<'_>, fonts: &dyn FontSource, x: u16, y: u16) -> Option<u16> {
        let cfg = self.layout_config();
        let layout = layout_page(page, fonts, &cfg).ok()?;
        layout.ayah_at(x as f32, y as f32, cfg.line_pitch()).filter(|&a| a != NO_AYAH)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_progress_counts_pages_to_the_next_start() {
        // A span on pages 50..=76, the next starting on 77.
        assert_eq!(span_pages(Some(50), Some(77), 50), Some((0, 27, 27)));
        assert_eq!(span_pages(Some(50), Some(77), 76), Some((26, 27, 1)));
        // The next one begins on this page, or the page is outside: nothing.
        assert_eq!(span_pages(Some(50), Some(77), 77), None);
        assert_eq!(span_pages(Some(50), Some(50), 50), None);
        assert_eq!(span_pages(Some(50), Some(77), 49), None);
        assert_eq!(span_pages(None, Some(77), 60), None);
    }

    #[test]
    fn header_progress_setting_persists() {
        for hp in [HeaderProgress::Surah, HeaderProgress::Juz, HeaderProgress::Goal, HeaderProgress::Off] {
            let mut p = Persisted::default();
            p.settings.header_progress = hp;
            assert_eq!(Persisted::from_text(&p.to_text()).settings.header_progress, hp);
        }
        // Older state files have no key: the default is the surah.
        assert_eq!(Persisted::from_text("page=3\n").settings.header_progress, HeaderProgress::Surah);
    }

    #[test]
    fn settings_taps_and_back_preserve_navigation() {
        let bytes = zoom_pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut app = App::new(Persisted::default());
        app.screen = Screen::Settings { cursor: 0 };
        let y = (app.ui_cfg().margin_top as f32 + app.row_h() * (1.2 + app.settings_len() as f32 + 0.5)) as u16;
        assert_eq!(app.handle(Event::Tap { x: 100, y }, &idx), Action::None);
        assert_eq!(app.screen, Screen::Settings { cursor: 0 });
        app.handle(Event::Back, &idx);
        let Screen::Menu { cursor } = app.screen else { panic!("expected menu") };
        assert_eq!(app.menu()[cursor as usize].0, MenuId::Settings);
        for sideways in [Sideways::Off, Sideways::Left] {
            let mut app = sideways_app(sideways);
            app.screen = Screen::Settings { cursor: 0 };
            let row = app.settings().iter().position(|(id, _)| *id == SettingId::FrontLight).unwrap();
            let top = app.ui_cfg().margin_top as f32 + app.row_h() * (1.2 + row as f32);
            let y = (top + app.row_h() - 18.0) as u16; // the track (lower part on tall rows)
            let (x0, x1) = app.slider_track();
            app.handle(Event::Tap { x: ((x0 + x1) / 2) as u16, y }, &idx);
            assert_eq!(app.state.settings.brightness, 50);
            // On a tall row the label sits over the track's left end: a tap
            // there cycles the row instead of setting the light to 0.
            if app.row_h() >= 58.0 {
                app.handle(Event::Tap { x: (x0 + 4) as u16, y: (top + 12.0) as u16 }, &idx);
                assert_ne!(app.state.settings.brightness, 0);
            }
        }
    }

    #[test]
    fn gray_test_opens_from_settings_only_when_enabled_and_returns() {
        let bytes = zoom_pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut app = App::new(Persisted::default());
        assert!(!app.settings().iter().any(|(id, _)| *id == SettingId::GrayTest));
        app.caps.gray_test = true;
        let row = app.settings().iter().position(|(id, _)| *id == SettingId::GrayTest).unwrap() as u8;
        assert_eq!(row + 1, app.settings_len(), "the gray test is the last row");
        app.screen = Screen::Settings { cursor: row };
        let before = app.state.settings;
        app.handle(Event::Select, &idx);
        assert_eq!(app.screen, Screen::GrayTest);
        assert!(app.raw_tones());
        assert_eq!(app.state.settings, before, "opening the test changed a setting");
        app.handle(Event::Next, &idx);
        assert_eq!(app.screen, Screen::Settings { cursor: row });
        assert!(!app.raw_tones());
    }

    #[test]
    fn persisted_roundtrip() {
        let mut p = Persisted::default();
        p.page = 377;
        p.bookmarks = alloc::vec![3, 50, 604];
        p.settings.onebit = true;
        p.settings.dark = true;
        p.settings.view = View::TopHalf;
        p.settings.swap_direction = true;
        p.settings.warmth = 75;
        let t = p.to_text();
        assert_eq!(Persisted::from_text(&t), p);
        // Garbage and missing keys fall back to defaults.
        let q = Persisted::from_text("page=9999\nbookmarks=1,x,700,2\nfoo=bar\n");
        assert_eq!(q.page, 1);
        assert_eq!(q.bookmarks, alloc::vec![1, 2]);
    }

    #[test]
    fn half_page_turns() {
        let mut app = App::new(Persisted::default());
        app.state.settings.view = View::TopHalf;
        assert_eq!(app.turn(true), Action::Save);
        assert_eq!(app.state.settings.view, View::BottomHalf);
        assert_eq!(app.page(), 1);
        app.turn(true);
        assert_eq!((app.page(), app.state.settings.view), (2, View::TopHalf));
        app.turn(false);
        assert_eq!((app.page(), app.state.settings.view), (1, View::BottomHalf));
        app.state.settings.swap_direction = true;
        app.turn(false); // swapped: acts as forward
        assert_eq!((app.page(), app.state.settings.view), (2, View::TopHalf));
    }

    #[test]
    fn full_view_stays_full_when_going_back() {
        let mut app = App::new(Persisted::default());
        app.state.page = 4;
        app.turn(false);
        assert_eq!((app.page(), app.state.settings.view), (3, View::Full));
        app.turn(true);
        assert_eq!((app.page(), app.state.settings.view), (4, View::Full));
    }

    fn sideways_app(turn: Sideways) -> App {
        let mut app = App::new(Persisted::default());
        app.caps.sideways = true;
        app.state.settings.sideways = turn;
        app
    }

    #[test]
    fn sideways_turns_by_thirds() {
        let mut app = sideways_app(Sideways::Left);
        app.state.page = 2;
        assert_eq!(app.turn(true), Action::Save);
        assert_eq!((app.page(), app.state.settings.third), (2, 1));
        app.turn(true);
        assert_eq!((app.page(), app.state.settings.third), (2, 2));
        app.turn(true);
        assert_eq!((app.page(), app.state.settings.third), (3, 0));
        app.turn(false);
        assert_eq!((app.page(), app.state.settings.third), (2, 2), "back lands on the previous page's last third");
        // A jump starts at the top of the page.
        app.go_to(100);
        assert_eq!((app.page(), app.state.settings.third), (100, 0));
        // The ends of the book stay put.
        app.state.page = 1;
        app.state.settings.third = 0;
        assert_eq!(app.turn(false), Action::None);
        app.state.page = PAGE_COUNT;
        app.state.settings.third = 2;
        // Turning on from the last page counts it as read (once).
        assert_eq!(app.turn(true), Action::Save);
        assert_eq!((app.page(), app.state.settings.third), (PAGE_COUNT, 2));
        assert_eq!(app.turn(true), Action::None);
    }

    #[test]
    fn sideways_layout_turns_the_screen() {
        let portrait = LayoutConfig::x4_full();
        for (turn, left) in [(Sideways::Left, true), (Sideways::Right, false)] {
            let mut app = sideways_app(turn);
            app.state.settings.frame = Frame::Ornate; // ignored sideways
            assert_eq!(app.screen_size(), (portrait.height, portrait.width));
            for third in 0..3u8 {
                app.state.settings.third = third;
                let c = app.layout_config();
                assert_eq!((c.width, c.height), (800, 480));
                assert_eq!((c.first_line, c.line_count), (third * SIDEWAYS_LINES, SIDEWAYS_LINES));
                // Turned left the device's right edge is on top.
                let (top, right, bottom, left_inset) = if left {
                    (portrait.inset_right, portrait.inset_bottom, portrait.inset_left, portrait.inset_top)
                } else {
                    (portrait.inset_left, portrait.inset_top, portrait.inset_right, portrait.inset_bottom)
                };
                assert_eq!(c.margin_top, top + 4, "{turn:?}");
                assert_eq!(c.margin_right, right + 18);
                assert_eq!(c.margin_bottom, bottom + 4);
                assert_eq!(c.margin_left, left_inset + 18);
            }
        }
        // A saved frame is kept for portrait but not drawn sideways.
        let mut app = sideways_app(Sideways::Left);
        app.state.settings.frame = Frame::Ornate;
        assert_eq!(app.frame(), Frame::Off);
        app.state.settings.sideways = Sideways::Off;
        assert_eq!(app.frame(), Frame::Ornate);
        // A device that cannot turn its screen ignores the setting.
        let mut app = sideways_app(Sideways::Left);
        app.caps.sideways = false;
        assert_eq!(app.sideways(), None);
        assert_eq!(app.screen_size(), (portrait.width, portrait.height));
    }

    #[test]
    fn sideways_setting_persists_and_hides_view() {
        let mut p = Persisted::default();
        p.settings.sideways = Sideways::Right;
        p.settings.third = 2;
        assert_eq!(Persisted::from_text(&p.to_text()), p);
        assert_eq!(Persisted::from_text("third=9\n").settings.third, 2);
        let mut app = sideways_app(Sideways::Off);
        let ids = |app: &App| app.settings().into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert!(ids(&app).contains(&SettingId::View));
        app.state.settings.sideways = Sideways::Left;
        assert!(!ids(&app).contains(&SettingId::View), "full / half page does not apply sideways");
        assert_eq!(ids(&app)[0], SettingId::Sideways);
        app.caps.sideways = false;
        assert!(!ids(&app).contains(&SettingId::Sideways));
    }

    /// A pack whose pages 1-3 each have a surah header, a basmalah and 13
    /// ayah lines (page 3 has an empty last line).
    fn zoom_pack() -> quran_pack::PackBytes {
        use quran_pack::{GlyphRec, LineAlign, LineKind, LineRec, PackModel, PageModel};
        let page = |n: u16| {
            let g = GlyphRec { font_id: n, glyph_id: 1, x_advance: 100, x_offset: 0, y_offset: 0, flags: quran_pack::GLYPH_WORD_START, ayah: 0, cluster: 0 };
            let lines = (0..15u16)
                .map(|i| {
                    let kind = match i {
                        0 => LineKind::SurahHeader,
                        1 => LineKind::Basmalah,
                        14 if n == 3 => LineKind::Empty,
                        _ => LineKind::Ayah,
                    };
                    let count = if kind == LineKind::Empty { 0 } else { 1 };
                    LineRec { kind, align: LineAlign::Justify, surah: 0, glyph_start: i, glyph_count: count, advance: 100, font_id: n }
                })
                .collect();
            PageModel { page: n, font_id: n, word_gap: 0, lines, glyphs: alloc::vec![g; 15] }
        };
        PackModel { pages: alloc::vec![page(1), page(2), page(3)], ..Default::default() }.serialize()
    }

    fn page_of(bytes: &quran_pack::PackBytes, n: u16) -> PageData<'_> {
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let l = idx.page_loc(n).unwrap();
        PageData::parse(&bytes.pages[l.offset as usize..(l.offset + l.len) as usize]).unwrap()
    }

    /// Feed `ev` with the current page's record, as the frontends do.
    fn zoom_ev(app: &mut App, bytes: &quran_pack::PackBytes, ev: Event) -> Action {
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let pd = page_of(bytes, app.page());
        app.handle_page(ev, &idx, Some(&pd))
    }

    fn zoomed(app: &App, bytes: &quran_pack::PackBytes) -> Option<(u16, u8)> {
        app.zoom_line(&page_of(bytes, app.page())).map(|l| (app.page(), l))
    }

    #[test]
    fn double_tap_magnifies_the_line_and_steps_through_the_page() {
        let bytes = zoom_pack();
        let mut app = App::new(Persisted::default());
        app.state.page = 2;
        assert!(app.holds_taps());
        // A double tap on the surah header magnifies the first ayah line.
        let cfg = app.layout_config();
        let y = |line: u8| (cfg.text_top() + (line as f32 + 0.5) * cfg.line_pitch()) as u16;
        assert_eq!(zoom_ev(&mut app, &bytes, Event::DoubleTap { x: 240, y: y(0) }), Action::Save);
        assert_eq!(zoomed(&app, &bytes), Some((2, 2)));
        // A double tap on a line magnifies that line; another one stops.
        zoom_ev(&mut app, &bytes, Event::DoubleTap { x: 240, y: y(6) });
        assert_eq!(app.zoom, None);
        zoom_ev(&mut app, &bytes, Event::DoubleTap { x: 240, y: y(6) });
        assert_eq!(zoomed(&app, &bytes), Some((2, 6)));
        // The lower half of the screen goes on a line, the upper half back;
        // the buttons step lines instead of pages.
        zoom_ev(&mut app, &bytes, Event::Tap { x: 240, y: 700 });
        assert_eq!(zoomed(&app, &bytes), Some((2, 7)));
        zoom_ev(&mut app, &bytes, Event::Tap { x: 240, y: 100 });
        zoom_ev(&mut app, &bytes, Event::Prev);
        assert_eq!(zoomed(&app, &bytes), Some((2, 5)));
        zoom_ev(&mut app, &bytes, Event::Next);
        assert_eq!(zoomed(&app, &bytes), Some((2, 6)));
        // Back stops zooming without leaving the page.
        zoom_ev(&mut app, &bytes, Event::Back);
        assert_eq!((app.zoom, app.page(), app.screen.clone()), (None, 2, Screen::Reading));
        // Not zoomed, the same tap turns the page.
        zoom_ev(&mut app, &bytes, Event::Tap { x: 10, y: 700 });
        assert_eq!(app.page(), 3);
    }

    #[test]
    fn the_zoomed_line_is_saved_and_comes_back() {
        let bytes = zoom_pack();
        let mut app = App::new(Persisted::default());
        app.state.page = 2;
        app.zoom = Some(Zoom { line: 6, forward: true });
        // A step changes the line: the state must be saved with it.
        assert_eq!(zoom_ev(&mut app, &bytes, Event::Next), Action::Save);
        assert_eq!(app.state.zoom, app.zoom);
        // Wake / restart: the saved text brings the same line back.
        let woke = App::new(Persisted::from_text(&app.state.to_text()));
        assert_eq!(zoomed(&woke, &bytes), zoomed(&app, &bytes));
        // Stopping is saved too.
        assert_eq!(zoom_ev(&mut app, &bytes, Event::Back), Action::Save);
        assert_eq!(Persisted::from_text(&app.state.to_text()).zoom, None);
        assert_eq!(Persisted::from_text("zoom=99,f\n").zoom, None);
        assert_eq!(Persisted::from_text("zoom=3,b\n").zoom, Some(Zoom { line: 3, forward: false }));
    }

    #[test]
    fn zoom_crosses_pages_skipping_headers() {
        let bytes = zoom_pack();
        let mut app = App::new(Persisted::default());
        app.state.page = 2;
        app.zoom = Some(Zoom { line: 14, forward: true });
        assert_eq!(zoomed(&app, &bytes), Some((2, 14)));
        // Past the last line: the next page, its first ayah line.
        assert_eq!(zoom_ev(&mut app, &bytes, Event::Next), Action::Save);
        assert_eq!(zoomed(&app, &bytes), Some((3, 2)));
        // Back before the first: the previous page's last ayah line.
        zoom_ev(&mut app, &bytes, Event::Prev);
        assert_eq!(zoomed(&app, &bytes), Some((2, 14)));
        // Page 3's last line is empty: going back onto it lands on line 13.
        app.state.page = 3;
        app.zoom = Some(Zoom { line: 14, forward: false });
        assert_eq!(zoomed(&app, &bytes), Some((3, 13)));
        // The swap setting swaps the buttons here too: Prev goes on, past
        // the page's last ayah line to the top of the next page.
        app.state.settings.swap_direction = true;
        zoom_ev(&mut app, &bytes, Event::Prev);
        assert_eq!((app.page(), app.zoom), (4, Some(Zoom { line: 0, forward: true })));
    }

    #[test]
    fn zoom_in_a_half_view_moves_to_the_other_half() {
        let bytes = zoom_pack();
        let mut app = App::new(Persisted::default());
        app.state.page = 2;
        app.state.settings.view = View::TopHalf;
        app.zoom = Some(Zoom { line: 7, forward: true });
        zoom_ev(&mut app, &bytes, Event::Next);
        // Lines 8-15 show line 8 again (index 7): the half starts there.
        assert_eq!(app.state.settings.view, View::BottomHalf);
        assert_eq!(zoomed(&app, &bytes), Some((2, 7)));
        zoom_ev(&mut app, &bytes, Event::Prev);
        assert_eq!((app.state.settings.view, zoomed(&app, &bytes)), (View::TopHalf, Some((2, 7))));
    }

    #[test]
    fn other_screens_take_double_taps_as_taps() {
        let bytes = zoom_pack();
        let mut app = App::new(Persisted::default());
        app.screen = Screen::Menu { cursor: 0 };
        assert!(!app.holds_taps());
        // On the menu's title band: back to the page, nothing magnified.
        zoom_ev(&mut app, &bytes, Event::DoubleTap { x: 240, y: 5 });
        assert_eq!((app.screen.clone(), app.zoom), (Screen::Reading, None));
        // The menu offers zooming only without a touch screen.
        assert!(!app.menu().iter().any(|(id, _)| *id == MenuId::Zoom));
        app.caps.buttons_only = true;
        let i = app.menu().iter().position(|(id, _)| *id == MenuId::Zoom).unwrap();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        app.activate_menu(i as u8, &idx);
        assert_eq!((app.screen.clone(), zoomed(&app, &bytes)), (Screen::Reading, Some((1, 2))));
        // A jump keeps the magnifier, on the new page's first line.
        app.zoom = Some(Zoom { line: 9, forward: true });
        app.jump(3);
        assert_eq!(zoomed(&app, &bytes), Some((3, 2)));
    }

    #[test]
    fn menu_rows_fit_and_touch_targets_follow_the_spacing() {
        for sideways in [Sideways::Off, Sideways::Left, Sideways::Right] {
            for buttons_only in [false, true] {
                for count in 0..=MAX_PLACES {
                    let mut app = sideways_app(sideways);
                    app.caps.buttons_only = buttons_only;
                    app.caps.wifi = true;
                    app.caps.clock = true;
                    app.state.places = [45, 293, 440, 576, 600][..count].to_vec();
                    app.screen = Screen::Menu { cursor: 0 };
                    let (n, rows) = (app.menu().len() as u16, app.rows());
                    // Portrait fits the whole menu; sideways keeps rows a
                    // finger tall and pages the rest.
                    if sideways == Sideways::Off {
                        assert!(n <= rows);
                    } else {
                        assert!(app.row_h() >= MIN_ROW_H, "row {}", app.row_h());
                    }
                    for i in 0..n {
                        app.screen = Screen::Menu { cursor: i as u8 };
                        let row = i % rows;
                        let y = app.ui_cfg().margin_top as f32 + app.row_h() * (1.2 + row as f32 + 0.5);
                        assert_eq!(app.row_at(y as u16), row);
                    }
                }
            }
        }
    }

    #[test]
    fn places_stack_up_with_each_jump() {
        let mut app = App::new(Persisted::default());
        app.state.page = 45; // al-Baqarah
        app.jump(293); // to al-Kahf, no page turned
        app.jump(440); // to Ya-Sin
        assert_eq!((app.page(), app.places()), (440, alloc::vec![293, 45]));
        // Back to a place: it comes off the stack, the page left goes on top.
        app.jump(45);
        assert_eq!((app.page(), app.places()), (45, alloc::vec![440, 293]));
        // Landing next to a place takes it off too; reading into one merges.
        app.jump(292);
        assert_eq!(app.places(), alloc::vec![45, 440]);
        app.state.page = 438;
        app.turn(true);
        app.turn(true);
        assert_eq!(app.state.places, alloc::vec![45]);
        // At most MAX_PLACES, newest first; survives a restart.
        for p in [100, 200, 300, 400, 500, 600] {
            app.jump(p);
        }
        assert_eq!(app.places(), alloc::vec![500, 400, 300, 200, 100]);
        let q = Persisted::from_text(&app.state.to_text());
        assert_eq!(q, app.state);
    }

    #[test]
    fn both_slider_tiles_open_the_place_shown() {
        for count in 1..=5 {
            for focus in 0..count {
                for slot in 0..count.min(2) {
                    let mut app = App::new(Persisted::default());
                    app.state.places = [45, 293, 440, 576, 600][..count].to_vec();
                    app.screen = Screen::Menu { cursor: 0 };
                    app.card = focus as u8;
                    let first = app.card_first();
                    assert!(first + count.min(2) <= count);
                    let expected = app.places()[first + slot];
                    let (x, _, w, _) = app.card_rect();
                    let tap = if slot == 0 { x + CARD_ARROW_W + 12 } else { x + w - CARD_ARROW_W - 12 };
                    app.card_tap(tap as u16);
                    assert_eq!(app.page(), expected);
                }
            }
        }
    }

    /// The places card slides through recent places and jumps to one; a swipe on another row leaves the menu.
    #[test]
    fn menu_stack_goes_back() {
        let bytes = zoom_pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut app = App::new(Persisted::default());
        assert!(!app.menu().iter().any(|(id, _)| matches!(id, MenuId::Places)));
        for p in [10, 20, 30, 40] {
            app.jump(p);
        }
        assert_eq!(app.places(), alloc::vec![30, 20, 10, 1]);
        // All places share one card, even when portrait has spare room.
        assert_eq!(app.menu()[0].0, MenuId::Places);
        assert_eq!(app.menu()[1].0, MenuId::GoTo);
        assert_eq!(app.card_rows(), 1);
        app.handle(Event::Menu, &idx);
        app.handle(Event::Next, &idx);
        app.handle(Event::Select, &idx);
        assert_eq!((app.screen.clone(), app.page()), (Screen::Reading, 20));
        // Swipe through the card, then tap its centre to open that place.
        app.open_menu();
        let row_y = |app: &App, r: u16| (app.ui_cfg().margin_top as f32 + app.row_h() * (1.2 + r as f32 + 0.5)) as u16;
        for _ in 0..3 {
            app.handle(Event::Swipe { dx: -40 }, &idx);
        }
        app.handle(Event::Tap { x: 300, y: row_y(&app, 0) }, &idx);
        assert_eq!(app.page(), 1);
        app.open_menu();
        let goto = app.menu().iter().position(|(id, _)| *id == MenuId::GoTo).unwrap() as u16;
        app.handle(Event::Tap { x: 100, y: row_y(&app, goto) }, &idx);
        assert_eq!(app.screen, Screen::GoToPage { digits: String::new() });
        // Sideways with the X4's menu there is room for one row: it slides.
        app.screen = Screen::Reading;
        app.caps.clock = true;
        app.caps.wifi = true;
        app.caps.sideways = true;
        app.state.settings.sideways = Sideways::Left;
        assert_eq!(app.menu()[0].0, MenuId::Places);
        app.handle(Event::Menu, &idx);
        app.handle(Event::Next, &idx);
        assert_eq!((app.screen.clone(), app.card), (Screen::Menu { cursor: 0 }, 1));
        app.handle(Event::Swipe { dx: 40 }, &idx);
        assert_eq!(app.card, 0);
        let (x, y, w, h) = app.card_rect();
        app.handle(Event::Tap { x: (x + w - 10) as u16, y: (y + h / 2) as u16 }, &idx);
        assert_eq!(app.card, 1);
        let back = app.places()[1];
        app.handle(Event::Tap { x: (x + CARD_ARROW_W + 12) as u16, y: (y + h / 2) as u16 }, &idx);
        assert_eq!((app.screen.clone(), app.page()), (Screen::Reading, back));
        // A swipe on another row leaves the menu and keeps the card as it was.
        app.open_menu();
        app.screen = Screen::Menu { cursor: 1 };
        let card = app.card;
        app.handle(Event::Swipe { dx: -40 }, &idx);
        assert_eq!((app.screen.clone(), app.card), (Screen::Reading, card));
        // Every place still shares the one sliding card.
        for p in [100, 200, 300, 400, 500] {
            app.jump(p);
        }
        assert_eq!(app.menu()[0].0, MenuId::Places);
        assert_eq!(app.card_rows(), 1);
        // The sideways menu pages: the footer's right half shows the next
        // page, whose rows open their own entries; the left half comes back.
        app.open_menu();
        let (rows, len) = (app.rows(), app.menu().len() as u16);
        assert!(len > rows, "rows {rows} items {len}");
        let footer = row_y(&app, rows);
        app.handle(Event::Tap { x: (app.base().width - 40) as u16, y: footer }, &idx);
        assert_eq!(app.screen, Screen::Menu { cursor: rows as u8 });
        let settings = app.menu().iter().position(|(id, _)| *id == MenuId::Settings).unwrap() as u16;
        assert!(settings >= rows);
        app.handle(Event::Tap { x: 100, y: row_y(&app, settings - rows) }, &idx);
        assert!(matches!(app.screen, Screen::Settings { .. }));
        app.screen = Screen::Menu { cursor: rows as u8 };
        app.handle(Event::Tap { x: 40, y: footer }, &idx);
        assert_eq!(app.screen, Screen::Menu { cursor: 0 });
    }

    #[test]
    fn sideways_settings_page_with_tall_rows() {
        let bytes = zoom_pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut app = sideways_app(Sideways::Left);
        app.screen = Screen::Settings { cursor: 0 };
        let (rows, len) = (app.rows(), app.settings_len() as u16);
        assert!(app.row_h() >= MIN_ROW_H && len > rows, "row {} rows {rows} len {len}", app.row_h());
        let row_y = |app: &App, r: u16| (app.ui_cfg().margin_top as f32 + app.row_h() * (1.2 + r as f32 + 0.5)) as u16;
        // Down past the page's last row moves onto the next page.
        for _ in 0..rows {
            app.handle(Event::Down, &idx);
        }
        assert_eq!(app.screen, Screen::Settings { cursor: rows as u8 });
        // A tap there changes the setting on that page, not the first page's.
        let before = app.state.settings.clone();
        app.handle(Event::Tap { x: 100, y: row_y(&app, 0) }, &idx);
        assert_eq!(app.screen, Screen::Settings { cursor: rows as u8 });
        assert_ne!(app.state.settings, before);
        assert_eq!(app.state.settings.sideways, before.sideways);
    }

    #[test]
    fn back_from_settings_lands_on_settings_with_places() {
        let bytes = zoom_pack();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        let mut app = App::new(Persisted::default());
        for p in [100, 200, 300, 400, 500, 600] {
            app.jump(p);
        }
        // The settings screen has fewer rows than the menu, so the places
        // card is shaped differently there; the cursor must follow the menu's.
        app.screen = Screen::Settings { cursor: 0 };
        app.handle(Event::Back, &idx);
        let Screen::Menu { cursor } = app.screen else { panic!("expected menu") };
        assert_eq!(app.menu()[cursor as usize].0, MenuId::Settings);
    }

    #[test]
    fn turning_next_to_a_place_merges_it() {
        let mut app = App::new(Persisted::default());
        app.state.page = 100;
        app.jump(300);
        app.jump(98);
        assert_eq!(app.state.places, alloc::vec![300, 100]);
        // Turning onto 99 (next to 100) merges it for good: turning on to 97
        // does not bring it back.
        app.turn(true);
        assert_eq!(app.page(), 99);
        app.go_to(97);
        assert_eq!(app.places(), alloc::vec![300]);
    }

    #[test]
    fn bookmarks_sorted() {
        let mut app = App::new(Persisted::default());
        app.state.page = 50;
        app.toggle_bookmark();
        app.state.page = 3;
        app.toggle_bookmark();
        assert_eq!(app.state.bookmarks, alloc::vec![3, 50]);
        app.toggle_bookmark();
        assert_eq!(app.state.bookmarks, alloc::vec![50]);
    }
}
