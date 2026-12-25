//! Kobo kiosk frontend for the Quran reader: boots instead of the stock
//! reader, draws through the framebuffer with 16-level grayscale e-ink
//! refreshes, takes taps and swipes from the touch panel, sleeps on the power
//! switch or after inactivity (showing a hadith card while asleep), and
//! exports the storage partition over USB (through Kobo's own hotplug script)
//! when a cable is detected.
//!
//!   rahl [--base DIR]        run the reader (default DIR: /mnt/onboard/.adds/rahl)
//!   rahl [--base DIR] probe  panel / touch diagnostics for 30 s, logged to DIR/rahl.log
//!   rahl message LINE...     show the lines on the panel and exit (the launcher's
//!                             reboot steps; touches nothing on the card)
//!
//! Exit codes: 0 normal, 11 = restart me (after a USB session the pack and
//! state are re-read), 12 = reboot the device (an update was dropped),
//! 13 = the watchdog restarted me (a step hung or a loop spun),
//! anything else = failure (the boot wrapper then starts the stock reader).
//!
//! Config (`DIR/rahl.cfg`, key=value, all optional):
//!   fb=/dev/fb0  touch_dev=/dev/input/event1  keys_dev=auto
//!   touch=swapxy,mirrorx      raw touch → screen mapping (see input.rs)
//!   rotate=auto|none|cw|ccw   framebuffer orientation handling
//!   waveform=gc16|auto|gc4|du e-ink waveform for page turns
//!   idle_sleep_min=10         0 disables automatic sleep
//!   usb_auto_s=20             seconds until a detected cable connects by itself (0 = ask only)
//!   sleep_card=1              show a hadith while asleep (needs quran/hadith.bin)
//!   cache_kib=16384           glyph bitmap cache budget
//!   gamma=0.8 contrast=1.0    tone curve (see quran_core::output)
//!   usb_script=/usr/local/Kobo/udev/usb   Kobo's mass-storage export script
//!   watchdog_s=20             a blocking step longer than this restarts the reader
//!   update_server=https://…   where the clock's time zone and updates come from
//!   log=1
//!   devlog=0                  1 = the developer log on a test device (sys::Log, docs/kobo.md)
//!
//! Wi-Fi (`DIR/wifi.txt`, written by the Wi-Fi screen or by hand: `ssid=`,
//! `password=`) is switched on only to set the clock and fetch updates.

mod fb;
mod input;
mod net;
mod sys;
mod watchdog;

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::rc::Rc;
use std::time::{Duration, Instant};

use quran_core::app::{Action, App, Caps, Event, FrameKey, PageRender, Persisted, Reply, Request, Screen, WifiConfig};
use quran_core::clock;
use quran_core::fontstore::{FontLoader, FontStore};
use quran_core::hadith::{Card, Cards};
use quran_core::output::{finish, map_lut, to_gray, FinishLut, ToneCurve};
use quran_core::uifont;
use quran_core::{Canvas, GlyphCache, LayoutConfig, TapGate};
use quran_pack::{PackIndex, PageData, PAGE_COUNT};

use fb::Framebuffer;
use input::{Device, Gesture, RawEvent, Touch, TouchMap, KEY_COVER, KEY_POWER};
use sys::{Config, Log, StatusFifo};
use watchdog::Phase;

const EXIT_RESTART: i32 = 11;
/// Ask the launcher to reboot the device once we have exited and released
/// the panel and input devices (rebooting from inside the reader hung the
/// kernel on the Mini).
const EXIT_REBOOT: i32 = 12;
/// The watchdog ended the reader: the launcher restarts it, and reboots
/// the device after three quick ones in a row.
const EXIT_WATCHDOG: i32 = 13;
const DEFAULT_BASE: &str = "/mnt/onboard/.adds/rahl";
/// A blocking step (font read, render, panel wait, log write) that lasts
/// this long is a hang: the watchdog restarts the reader. Every armed step
/// normally finishes in under a second; the panel wait gives up after 4 s.
const DEFAULT_WATCHDOG_S: u32 = 20;
/// Heartbeat for the launcher (tmpfs): see `watchdog`.
const HEARTBEAT: &str = "/tmp/rahl.alive";
/// The USB product id of this model (set once the model is known).
static USB_PRODUCT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
const UPDATE_TARBALL: &str = net::UPDATE_TARBALL;

/// Added to an animation frame's wait on the Kobo: its panel driver
/// refreshes for 400-600 ms after taking a frame.
const ANIM_PANEL_MS: u64 = 450;
/// Times a failed animation frame is shown again before moving on.
const ANIM_RETRIES: u8 = 3;

struct DiskLoader {
    dir: PathBuf,
    paths: Vec<(u16, String)>,
}

impl FontLoader for DiskLoader {
    fn load(&mut self, font_id: u16) -> Option<Vec<u8>> {
        let path = &self.paths.iter().find(|(id, _)| *id == font_id)?.1;
        let _phase = watchdog::enter(Phase::Font, font_id as u32);
        fs::read(self.dir.join(path)).ok()
    }
}

impl DiskLoader {
    /// The pack has a font with this id.
    fn has(&self, font_id: u16) -> bool {
        self.paths.iter().any(|(id, _)| *id == font_id)
    }
}

/// How long one slice of idle work may run before the loop looks at the
/// input again.
const SLICE: Duration = Duration::from_millis(12);

/// A neighbour's frame being made while idle: the screen drawn a few
/// glyphs at a time into a canvas of its own (the foreground draws in
/// between), then converted.
struct Job {
    key: FrameKey,
    render: PageRender,
    /// When it began, the time spent on it and in how many slices (for the
    /// log).
    began: Instant,
    busy: Duration,
    slices: u32,
}

/// The hadith card file: only its header/index stays in memory; one card is
/// read from disk each time the device goes to sleep.
struct SleepCards {
    path: PathBuf,
    prefix: Vec<u8>,
    count: u32,
    seq_path: PathBuf,
}

impl SleepCards {
    /// Cards built for this panel first (`hadith_1072x1448.bin` on a Glo
    /// HD), then the generic `hadith.bin` (600×800), whose size must match.
    fn open(pack_dir: &Path, base: &Path, width: usize, height: usize, log: &Log) -> Option<(Self, Vec<(u16, String)>)> {
        let sized = pack_dir.join(format!("hadith_{width}x{height}.bin"));
        let path = if sized.exists() { sized } else { pack_dir.join("hadith.bin") };
        let mut f = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                log.line(&format!("no sleep cards ({}: {e})", path.display()));
                return None;
            }
        };
        let size = f.metadata().ok()?.len();
        let mut header = [0u8; 32];
        f.read_exact(&mut header).ok()?;
        let n = match Cards::prefix_len(&header) {
            Ok(n) => n,
            Err(e) => {
                log.line(&format!("bad hadith.bin header: {e:?}"));
                return None;
            }
        };
        // The header is untrusted input (the USB recovery path lets anyone
        // drop a file here): never allocate more than the file holds, nor
        // more than a sane index for this device (604 pages' worth of cards
        // is well under this; 256 MB of RAM).
        const MAX_INDEX: u64 = 8 << 20;
        if n as u64 > size || n as u64 > MAX_INDEX {
            log.line(&format!("bad hadith.bin: index of {n} B (file {size} B, cap {MAX_INDEX})"));
            return None;
        }
        let mut prefix = vec![0u8; n];
        f.seek(SeekFrom::Start(0)).ok()?;
        f.read_exact(&mut prefix).ok()?;
        let cards = match Cards::parse(&prefix) {
            Ok(c) => c,
            Err(e) => {
                log.line(&format!("bad hadith.bin index: {e:?}"));
                return None;
            }
        };
        if cards.width() as usize != width || cards.height() as usize != height {
            log.line(&format!(
                "sleep cards are {}x{}, this panel is {width}x{height}: build them with quran-build hadith --width {width} --height {height}",
                cards.width(),
                cards.height()
            ));
            return None;
        }
        let fonts: Vec<(u16, String)> = cards.fonts().map(|f| (f.id, f.path)).collect();
        let count = cards.count();
        log.line(&format!("sleep cards: {count} from {} ({} B index, fonts {:?})", path.display(), n, fonts.iter().map(|f| f.1.as_str()).collect::<Vec<_>>()));
        Some((SleepCards { path, prefix, count, seq_path: base.join("sleep.seq") }, fonts))
    }

    /// The next card in a fixed shuffled order (a prime stride walks every
    /// card before repeating); the position persists across restarts.
    fn next(&self) -> Option<Vec<u8>> {
        if self.count == 0 {
            return None;
        }
        let _phase = watchdog::enter(Phase::Read, 0);
        let seq: u32 = fs::read_to_string(&self.seq_path).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        let idx = ((seq as u64 * 7919) % self.count as u64) as u32;
        let _ = fs::write(&self.seq_path, format!("{}\n", seq.wrapping_add(1)));
        let cards = Cards::parse(&self.prefix).ok()?;
        let (off, len) = cards.card_span(idx).ok()?;
        // One card is a screenful of positioned glyphs; cap the allocation
        // well above that so a corrupt span can never ask for megabytes.
        const MAX_CARD: usize = 1 << 20;
        let mut f = File::open(&self.path).ok()?;
        if len > MAX_CARD || (off as u64).saturating_add(len as u64) > f.metadata().ok()?.len() {
            return None;
        }
        f.seek(SeekFrom::Start(off as u64)).ok()?;
        let mut buf = vec![0u8; len];
        f.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

struct Reader {
    idx_bytes: Vec<u8>,
    pages_bin: Vec<u8>,
    fonts: FontStore,
    loader: DiskLoader,
    cache: GlyphCache,
    app: App,
    state_path: PathBuf,
    wifi_path: PathBuf,
    canvas: Canvas,
    curve: ToneCurve,
    threshold: u8,
    /// Coverage → luminance for the current look, built again when it changes.
    lut: FinishLut,
    /// Reading frames for the current screen and its neighbours, so a turn
    /// either way (and back, and a redraw after a menu or sleep) is a copy.
    frames: Vec<(FrameKey, Rc<Vec<u8>>)>,
    /// Neighbours whose render failed: not tried again until a turn moves on.
    failed: Vec<FrameKey>,
    /// The neighbour frame the idle work is making, a slice at a time.
    job: Option<Job>,
    /// A finished job's canvas, for the next one.
    spare: Option<Canvas>,
    /// The page whose neighbour fonts the idle work is loading (one a
    /// slice), and the fonts it has tried for it.
    fonts_for: Option<u16>,
    fonts_tried: Vec<u16>,
    /// The front light level last set (the kernel keeps none to read
    /// back); `None` before the first.
    light: Option<u8>,
    /// A front light write that failed: the level and when, so it is tried
    /// again, but not on every call.
    light_failed: Option<(u8, Instant)>,
}

/// Page `p`'s record, `None` when the pack lacks it.
fn page_data<'a>(idx: &PackIndex<'_>, pages_bin: &'a [u8], p: u16) -> Option<PageData<'a>> {
    let l = idx.page_loc(p).ok().filter(|l| l.len > 0)?;
    pages_bin.get(l.offset as usize..(l.offset + l.len) as usize).and_then(|b| PageData::parse(b).ok())
}

/// Draw `app`'s screen and convert it through `lut` (see `Reader::lut`).
fn render_screen(app: &App, idx_bytes: &[u8], pages_bin: &[u8], fonts: &FontStore, canvas: &mut Canvas, cache: &mut GlyphCache, lut: &[u8; 256]) -> Result<Vec<u8>, String> {
    let _phase = watchdog::enter(Phase::Render, if app.screen == Screen::Reading { app.page() as u32 } else { 0 });
    let idx = PackIndex::parse(idx_bytes).map_err(|e| format!("{e:?}"))?;
    let page = page_data(&idx, pages_bin, app.page());
    let faces = fonts.faces();
    app.render(&idx, page.as_ref(), &faces, canvas, cache).map_err(|e| format!("{e:?}"))?;
    Ok(map_lut(canvas, lut))
}

impl Reader {
    /// The ayah the khatam ending shows, read from `ayahs.bin` once (an
    /// unreadable record leaves the ending without its Arabic).
    fn supply_ayah(&mut self) {
        let want = match PackIndex::parse(&self.idx_bytes) {
            Ok(idx) => self.app.wanted_ayah(&idx),
            Err(_) => None,
        };
        let Some((ayah, loc)) = want else { return };
        let read = || -> std::io::Result<Vec<u8>> {
            let mut f = File::open(self.loader.dir.join("ayahs.bin"))?;
            f.seek(SeekFrom::Start(loc.offset as u64))?;
            let mut buf = vec![0u8; loc.len as usize];
            f.read_exact(&mut buf)?;
            Ok(buf)
        };
        let bytes = read().unwrap_or_default();
        self.app.give_ayah(ayah, &bytes);
    }

    /// The shared fonts and the page's own font: what one frame needs.
    fn ensure_page_font(&mut self, p: u16) {
        for id in quran_pack::SHARED_FONTS {
            self.fonts.ensure(id, true, &mut self.loader);
        }
        self.fonts.ensure_page(p, &mut self.loader);
    }

    /// Luminance frame for the current screen. A reading frame comes from
    /// the cache when it is there (finished here when the idle work is half
    /// way through it); one drawn here loads only its page's own font first,
    /// the neighbours' fonts load while idle.
    fn frame(&mut self) -> Result<Rc<Vec<u8>>, String> {
        let reading = self.app.screen == Screen::Reading;
        let key = self.app.frame_key();
        if reading {
            self.trim_frames();
            if let Some(f) = self.cached(key) {
                return Ok(f);
            }
            self.ensure_page_font(self.app.page());
            // Half drawn already: the rest of it costs less than all of it.
            if self.job.as_ref().is_some_and(|j| j.key == key) {
                self.job_step(&mut || false, None);
                if let Some(f) = self.cached(key) {
                    return Ok(f);
                }
            }
        } else {
            // Menus and lists draw with the shared fonts only.
            for id in quran_pack::SHARED_FONTS {
                self.fonts.ensure(id, true, &mut self.loader);
            }
            self.supply_ayah();
        }
        let Reader { app, idx_bytes, pages_bin, fonts, canvas, cache, curve, threshold, lut, .. } = self;
        let lut = lut.get(&curve.with_dark(app.state.settings.dark), app.state.settings.ink, app.state.settings.onebit, *threshold);
        let lum = Rc::new(render_screen(app, idx_bytes, pages_bin, fonts, canvas, cache, lut)?);
        if reading {
            self.frames.push((key, Rc::clone(&lum)));
        }
        Ok(lum)
    }

    /// The cached frame for `key`, if there is one.
    fn cached(&self, key: FrameKey) -> Option<Rc<Vec<u8>>> {
        self.frames.iter().find(|(k, _)| *k == key).map(|(_, f)| Rc::clone(f))
    }

    /// The reader as it would be after `ev` from here, missing pages
    /// skipped the way `handle` skips them.
    fn turned(&self, ev: Event) -> App {
        let mut tmp = self.app.clone();
        tmp.screen = Screen::Reading;
        let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
        let before = tmp.page();
        tmp.assume_read();
        // With a line magnified, the next or previous line.
        tmp.handle_page(ev, &idx, page_data(&idx, &self.pages_bin, before).as_ref());
        tmp.state.page = self.landed(before, tmp.page());
        tmp
    }

    /// The frames a turn can need from here: this screen's, the next one's
    /// and the previous one's (in the half-page view those differ in view,
    /// not only in page).
    fn wanted_keys(&self) -> [FrameKey; 3] {
        [self.app.frame_key(), self.turned(Event::Next).frame_key(), self.turned(Event::Prev).frame_key()]
    }

    /// Drop every frame a turn from here cannot show, and the idle work on
    /// one.
    fn trim_frames(&mut self) {
        let keep = self.wanted_keys();
        self.frames.retain(|(k, _)| keep.contains(k));
        self.failed.retain(|k| keep.contains(k));
        if self.job.as_ref().is_some_and(|j| !keep.contains(&j.key)) {
            self.spare = self.job.take().map(|j| j.render.into_canvas());
        }
    }

    /// One slice of idle work (`SLICE` at most, plus the step it is on)
    /// toward the frames a turn from here can need: the neighbours' fonts,
    /// one a slice, then the next screen's frame (the likelier turn) and
    /// the previous one's, each drawn a few glyphs at a time. The main loop
    /// looks at the input between slices. True while there is more to do.
    fn idle_work(&mut self, log: &Log) -> bool {
        if self.app.screen != Screen::Reading {
            return false;
        }
        let t0 = Instant::now();
        let mut stop = || t0.elapsed() >= SLICE;
        self.trim_frames();
        if self.neighbour_font() {
            return true;
        }
        let mut worked = false;
        loop {
            if self.job.is_none() {
                self.job = self.next_job();
                if self.job.is_none() {
                    return worked;
                }
            }
            if let Some(job) = &mut self.job {
                job.slices += 1;
            }
            worked = true;
            if !self.job_step(&mut stop, Some(log)) || stop() {
                return true;
            }
        }
    }

    /// Load one font a turn from here needs that is not in memory yet: the
    /// shared ones, then the current page's and its neighbours' (and their
    /// companions). The ones in memory are touched first, so the load never
    /// pushes another of them out. False once every one is loaded or has
    /// been tried.
    fn neighbour_font(&mut self) -> bool {
        let p = self.app.page();
        if self.fonts_for != Some(p) {
            self.fonts_for = Some(p);
            self.fonts_tried.clear();
        }
        // (font, pinned): the shared fonts stay for good.
        let mut want: Vec<(u16, bool)> = quran_pack::SHARED_FONTS.iter().map(|&id| (id, true)).collect();
        for q in [p, p + 1, p.wrapping_sub(1)] {
            if (1..=PAGE_COUNT).contains(&q) {
                want.extend([(q, false), (quran_pack::companion_font_id(q), false)]);
            }
        }
        want.retain(|&(id, _)| self.loader.has(id));
        for &(id, pinned) in &want {
            if self.fonts.contains(id) {
                self.fonts.ensure(id, pinned, &mut self.loader);
            }
        }
        let Some((id, pinned)) = want.into_iter().find(|&(id, _)| !self.fonts.contains(id) && !self.fonts_tried.contains(&id)) else {
            return false;
        };
        self.fonts_tried.push(id);
        self.fonts.ensure(id, pinned, &mut self.loader);
        true
    }

    /// The next neighbour frame to make: not the current screen, not
    /// cached, not failed.
    fn next_job(&mut self) -> Option<Job> {
        let cur = self.app.frame_key();
        let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
        for ev in [Event::Next, Event::Prev] {
            let tmp = self.turned(ev);
            let key = tmp.frame_key();
            if key == cur || tmp.screen != Screen::Reading || self.frames.iter().any(|(k, _)| *k == key) || self.failed.contains(&key) {
                continue;
            }
            let record = idx
                .page_loc(tmp.page())
                .ok()
                .filter(|l| l.len > 0)
                .and_then(|l| self.pages_bin.get(l.offset as usize..(l.offset + l.len) as usize))
                .map(|b| b.to_vec());
            let canvas = self.spare.take().unwrap_or_else(|| Canvas::new(self.canvas.width, self.canvas.height));
            return Some(Job { key, render: PageRender::new(tmp, record, canvas), began: Instant::now(), busy: Duration::ZERO, slices: 0 });
        }
        None
    }

    /// Take the idle work's job on until it is over or `stop` says to stop
    /// (asked between glyphs and font loads). False when it stopped half
    /// way; true when it is over: its frame cached, or failed (logged when
    /// there is a log, and not tried again until a turn moves on).
    fn job_step(&mut self, stop: &mut dyn FnMut() -> bool, log: Option<&Log>) -> bool {
        let Some(mut job) = self.job.take() else { return true };
        let t0 = Instant::now();
        let p = job.render.app().page();
        let _phase = watchdog::enter(Phase::Render, p as u32);
        let fail = |reader: &mut Reader, job: Job, why: String| {
            if let Some(log) = log {
                log.line(&format!("prefetch error: page {p}: {why}"));
            }
            reader.failed.push(job.key);
            reader.spare = Some(job.render.into_canvas());
            true
        };
        // Every font the page needs, loaded: the foreground may have pushed
        // one out since the last slice, and a glyph without its font would
        // be left out of the frame. (Font, pinned): the shared fonts stay.
        let needed = || quran_pack::SHARED_FONTS.into_iter().map(|id| (id, true)).chain([(p, false), (quran_pack::companion_font_id(p), false)]);
        while let Some((id, pinned)) = needed().find(|&(id, _)| self.loader.has(id) && !self.fonts.contains(id)) {
            if !self.fonts.ensure(id, pinned, &mut self.loader) {
                return fail(self, job, format!("font {id} would not load"));
            }
            if stop() {
                job.busy += t0.elapsed();
                self.job = Some(job);
                return false;
            }
        }
        let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
        let faces = self.fonts.faces();
        let drawn = job.render.step(&idx, &faces, &mut self.cache, stop);
        drop(faces);
        match drawn {
            Ok(false) => {
                job.busy += t0.elapsed();
                self.job = Some(job);
                false
            }
            Ok(true) => {
                let s = &job.render.app().state.settings;
                let lut = self.lut.get(&self.curve.with_dark(s.dark), s.ink, s.onebit, self.threshold);
                self.frames.push((job.key, Rc::new(map_lut(job.render.canvas(), lut))));
                if let Some(log) = log {
                    log.line(&format!(
                        "prefetch page {} {:?}: {:.1} ms of work in {} slices, ready {:.1} ms after it began (cache {} glyphs, {} KiB)",
                        job.key.page,
                        job.key.view,
                        (job.busy + t0.elapsed()).as_secs_f64() * 1e3,
                        job.slices,
                        job.began.elapsed().as_secs_f64() * 1e3,
                        self.cache.len(),
                        self.cache.used_bytes() / 1024
                    ));
                }
                self.spare = Some(job.render.into_canvas());
                true
            }
            Err(e) => fail(self, job, format!("{e:?}")),
        }
    }

    /// The reading progress as a `width`×`height` luminance frame, when it
    /// is the chosen sleep screen.
    fn progress_frame(&self, width: usize, height: usize) -> Option<Vec<u8>> {
        if !self.app.sleep_progress() {
            return None;
        }
        let idx = PackIndex::parse(&self.idx_bytes).ok()?;
        let _phase = watchdog::enter(Phase::Render, 0);
        let mut c = Canvas::new(width, height);
        self.app.draw_sleep_progress(&idx, &mut c).then(|| quran_core::progress::face::gray16(&c))
    }

    /// Draw one sleep card (see `quran_core::hadith`) as a luminance frame.
    fn card_frame(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let card = Card::parse(bytes).map_err(|e| format!("{e:?}"))?;
        for id in card.font_ids() {
            if !self.fonts.ensure(id, true, &mut self.loader) {
                return Err(format!("card font {id} missing"));
            }
        }
        let _phase = watchdog::enter(Phase::Render, 0);
        let Reader { fonts, canvas, cache, curve, app, .. } = self;
        canvas.clear();
        let faces = fonts.faces();
        card.draw(&faces, canvas, cache);
        app.draw_sleep_battery(canvas, &card);
        Ok(finish(canvas, &curve.with_dark(app.state.settings.dark), app.state.settings.ink, false, 0))
    }

    fn save_state(&mut self, log: &Log) {
        let _phase = watchdog::enter(Phase::State, 0);
        if let Err(e) = fs::write(&self.state_path, self.app.state.to_text()) {
            log.line(&format!("could not save state: {e}"));
        }
        if self.app.take_wifi_dirty() {
            if let Err(e) = fs::write(&self.wifi_path, self.app.wifi.to_text()) {
                log.line(&format!("could not save wifi.txt: {e}"));
            }
        }
        log.mark_dirty();
    }

    fn has_page(&self, page: u16) -> bool {
        PackIndex::parse(&self.idx_bytes).ok().and_then(|i| i.page_loc(page).ok()).map(|l| l.len > 0).unwrap_or(false)
    }

    /// Partial packs: continue in the same direction to the nearest page present.
    fn skip_missing(&mut self, before: u16) {
        self.app.state.page = self.landed(before, self.app.page());
    }

    /// Where a move from `before` to `now` lands once missing pages are
    /// skipped: on in the same direction to the nearest page present, or
    /// back at `before` when there is none.
    fn landed(&self, before: u16, now: u16) -> u16 {
        if now == before || self.has_page(now) {
            return now;
        }
        let dir: i32 = if now > before { 1 } else { -1 };
        let mut p = now as i32;
        while (1..=PAGE_COUNT as i32).contains(&p) && !self.has_page(p as u16) {
            p += dir;
        }
        if (1..=PAGE_COUNT as i32).contains(&p) { p as u16 } else { before }
    }

    /// A tap on a word while a listening session wants words becomes
    /// [`Event::Word`]; any other event is returned as it is.
    fn word_event(&mut self, ev: Event) -> Event {
        let Event::Tap { x, y } = ev else { return ev };
        if !self.app.wants_words() {
            return ev;
        }
        let p = self.app.page();
        self.ensure_page_font(p);
        let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
        let Some(pd) = page_data(&idx, &self.pages_bin, p) else { return ev };
        self.app.word_at(&pd, &self.fonts.faces(), x, y).unwrap_or(ev)
    }

    /// Set the front light to the brightness setting when that is not what
    /// it was last set to (or to `0` while asleep: `level`).
    fn set_light(&mut self, level: Option<u8>, log: &Log) {
        if !self.app.caps.frontlight {
            return;
        }
        let want = level.unwrap_or(self.app.state.settings.brightness);
        if self.light == Some(want) {
            return;
        }
        // A failed write is tried again after a while (the light stays as
        // it was meanwhile, and `light` keeps the last level that took).
        if let Some((level, at)) = self.light_failed {
            if level == want && at.elapsed() < Duration::from_secs(10) {
                return;
            }
        }
        match sys::set_frontlight(want) {
            Ok(()) => {
                self.light = Some(want);
                self.light_failed = None;
            }
            Err(e) => {
                log.line(&format!("front light {want}%: {e}"));
                self.light_failed = Some((want, Instant::now()));
            }
        }
    }

    /// The front light at the brightness setting (see `set_light`).
    fn apply_light(&mut self, log: &Log) {
        self.set_light(None, log);
    }

    /// Apply an event. Returns `Some(full_refresh)` when the screen must be redrawn.
    fn handle(&mut self, ev: Event, log: &Log) -> Option<bool> {
        let ev = self.word_event(ev);
        let before = self.app.page();
        // Leaving a menu/list for the page always deserves a clean flash.
        let from_menu = self.app.screen != Screen::Reading;
        let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
        let ev = match (ev, &self.app.screen) {
            (Event::Tap { x, y }, Screen::GoToPage { .. }) => self.app.keypad_event(x, y).unwrap_or(ev),
            _ => ev,
        };
        let page = page_data(&idx, &self.pages_bin, self.app.page());
        let in_view = self.app.full_view();
        let dark = self.app.state.settings.dark;
        let action = self.app.handle_page(ev, &idx, page.as_ref());
        self.skip_missing(before);
        let to_reading = from_menu && self.app.screen == Screen::Reading;
        // A full-screen view (the progress after a khatam's last page) comes
        // up clean, as the page does after a menu.
        let to_view = !in_view && self.app.full_view();
        // Dark mode turned on or off changes nearly every pixel: a clean refresh.
        let to_view = to_view || self.app.state.settings.dark != dark;
        match action {
            Action::None => None,
            Action::Redraw { full } => Some(full || to_reading || to_view),
            Action::Save => {
                self.save_state(log);
                // `go_to` resets the counter on the turn that earned a full refresh.
                Some(to_reading || to_view || (self.app.page() != before && self.app.turns_since_full == 0))
            }
        }
    }

    /// Redraw the current screen with a full refresh (after sleep, USB,
    /// menus): the page's kept frame when it has one.
    fn redraw(&mut self, fb: &mut Framebuffer, waveform: u32, log: &Log) {
        match self.frame() {
            Ok(lum) => {
                fb.blit(&lum);
                if let Err(e) = fb.refresh(true, waveform) {
                    log.line(&format!("refresh failed: {e}"));
                }
            }
            Err(e) => log.line(&format!("render error: {e}")),
        }
        log_panel(fb, log);
    }
}

/// A panel wait that gave up or failed is worth a log line: it is the
/// first sign of a controller or panel-power problem.
fn log_panel(fb: &mut Framebuffer, log: &Log) {
    if let Some(w) = fb.take_warning() {
        log.line(&w);
    }
}

fn waveform_from(name: &str) -> u32 {
    match name {
        "auto" => fb::WAVEFORM_AUTO,
        "gc4" => fb::WAVEFORM_GC4,
        "du" => fb::WAVEFORM_DU,
        _ => fb::WAVEFORM_GC16,
    }
}

/// Draw a few lines of UI text on a blank page and show it.
fn show_message(fb: &mut Framebuffer, lines: &[&str], divider: bool) {
    let (w, h) = (fb.width, fb.height);
    let mut canvas = Canvas::new(w, h);
    let mut y = (h / 4) as i32;
    for (i, l) in lines.iter().enumerate() {
        let zoom = if i == 0 { 5 } else { 3 };
        uifont::draw_text_centered(&mut canvas, l, (w / 2) as i32, y, zoom, 255);
        y += 7 * zoom as i32 + 18;
    }
    if divider {
        canvas.fill_rect(24, (h / 2) as i32 - 1, w as i32 - 48, 3, 255);
    }
    let lum = to_gray(&canvas, &ToneCurve::default(), 16);
    fb.blit(&lum);
    let _ = fb.refresh(true, fb::WAVEFORM_GC16);
    fb.wait_previous();
}

fn fail(fb: &mut Option<Framebuffer>, log: &Log, msg: &str, code: i32) -> ! {
    log.line(&format!("fatal: {msg}"));
    if let Some(fb) = fb {
        show_message(fb, &["RAHL", "COULD NOT START", msg, "STARTING STOCK READER"], false);
    }
    process::exit(code)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Usb {
    Idle,
    /// Cable detected: asking whether to export storage; connects by itself
    /// at `deadline` unless the user declines.
    Prompt { deadline: Option<Instant> },
    /// Partition exported to the host; waiting for unplug.
    Storage,
}

/// Run Kobo's hotplug script with ACTION=add (export /mnt/onboard over USB)
/// or ACTION=remove (re-mount it). The identity fields mirror what the stock
/// reader passes so the host sees the same device.
fn usb_script(script: &str, action: &str, log: &Log) -> bool {
    let product = USB_PRODUCT.get().copied().unwrap_or("0x4183");
    let version = {
        let _phase = watchdog::enter(Phase::Read, 0);
        fs::read_to_string("/mnt/onboard/.kobo/version").unwrap_or_default()
    };
    let mut fields = version.trim().split(',');
    let sn = fields.next().unwrap_or("").to_string();
    let fw = fields.nth(1).unwrap_or("").to_string();
    let _phase = watchdog::enter(Phase::Usb, 0);
    let status = Command::new("/bin/sh")
        .arg(script)
        .env("ACTION", action)
        .env("PRODUCT_ID", product)
        .env("VERSION", fw)
        .env("SN", sn)
        .status();
    match status {
        Ok(st) => {
            log.line(&format!("usb script {action}: {st}"));
            st.success()
        }
        Err(e) => {
            log.line(&format!("usb script {action} failed to run: {e}"));
            false
        }
    }
}

fn show_usb_prompt(fb: &mut Framebuffer, auto_s: u32) {
    let auto = format!("CONNECTS BY ITSELF IN {auto_s} S");
    let mut lines = vec!["USB CONNECTED", "TAP HERE TO CONNECT", "TO THE COMPUTER"];
    lines.push(if auto_s > 0 { auto.as_str() } else { "" });
    lines.extend(["", "", "", "TAP HERE TO KEEP READING"]);
    show_message(fb, &lines, true);
}

/// Hand the partition to the host. While it is exported nothing here may
/// write to it, so the log is paused until the cable is pulled.
fn export_storage(reader: &mut Reader, fb: &mut Framebuffer, log: &Log, script: &str) -> bool {
    log.line("exporting storage over USB");
    reader.save_state(log);
    log.sync_if_dirty();
    show_message(fb, &["CONNECTING", "PLEASE WAIT"], false);
    log.pause();
    let ok = usb_script(script, "add", log);
    if ok {
        show_message(fb, &["USB STORAGE MODE", "UNPLUG TO RESUME READING"], false);
    } else {
        log.resume();
        log.line("usb export failed; re-mounting and restarting");
        show_message(fb, &["USB EXPORT FAILED", "RESTARTING"], false);
        usb_script(script, "remove", log);
    }
    ok
}

/// The cable was pulled during a storage session: re-mount, then restart so
/// the (possibly updated) pack and state are read fresh. A dropped update
/// tarball needs a real reboot: rcS installs it at boot.
fn end_storage(fb: &mut Framebuffer, log: &Log, script: &str, base: &Path) -> ! {
    show_message(fb, &["USB DISCONNECTED", "RESTARTING"], false);
    usb_script(script, "remove", log);
    log.resume();
    log.line("usb session ended");
    let update = {
        let _phase = watchdog::enter(Phase::State, 0);
        let u = Path::new(UPDATE_TARBALL).exists() || base.join("reboot").exists();
        let _ = fs::remove_file(base.join("reboot"));
        u
    };
    if update {
        log.line("update tarball or reboot marker found: asking the launcher to reboot");
        log.sync_if_dirty();
        show_message(fb, &["UPDATE FOUND", "REBOOTING"], false);
        fb.wait_previous();
        process::exit(EXIT_REBOOT);
    }
    log.sync_if_dirty();
    process::exit(EXIT_RESTART)
}

fn poll(fds: &mut [libc::pollfd], timeout_ms: i32) -> i32 {
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) }
}

/// `revents` bits that mean the descriptor is dead: `poll` then returns at
/// once every time, so a loop that ignores them spins and never reaches
/// its idle work (prefetch, log flush, idle sleep).
const POLL_BAD: i16 = libc::POLLERR | libc::POLLHUP | libc::POLLNVAL;

/// Why the device should be awake.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wake {
    None,
    /// Power-switch press or the sleep cover opened (`cover`), `after_ms`
    /// into the wait.
    Switch { after_ms: u32, cover: bool },
    /// A line from udev (USB plug/unplug) is waiting in `status_lines`.
    Status,
    /// External power appeared or went away.
    Power,
}

/// Wait up to `timeout_ms` for a reason to be awake: a power-switch event,
/// a hardware-status line (left in `status_lines` for the main loop), or a
/// change of external power against `powered_before` (polled every 2 s and
/// once more at the end). Used for every wait inside the sleep loop so a
/// cable plugged in while the device dozes still gets the USB prompt.
fn wait_wake(keys: &mut [Device], fifo: &mut Option<StatusFifo>, status_lines: &mut Vec<String>, powered_before: Option<bool>, timeout_ms: i32, log: Option<&Log>) -> Wake {
    let _phase = watchdog::enter(Phase::Idle, 0);
    let started = Instant::now();
    let end = started + Duration::from_millis(timeout_ms as u64);
    let mut raw = Vec::new();
    let mut last_power = Instant::now();
    loop {
        let left = end.saturating_duration_since(Instant::now()).as_millis() as i32;
        if left <= 0 {
            return if sys::usb_powered() != powered_before { Wake::Power } else { Wake::None };
        }
        let mut fds: Vec<libc::pollfd> = keys.iter().map(|k| libc::pollfd { fd: k.fd(), events: libc::POLLIN, revents: 0 }).collect();
        let fifo_i = fds.len();
        if let Some(f) = fifo.as_ref() {
            fds.push(libc::pollfd { fd: f.fd(), events: libc::POLLIN, revents: 0 });
        }
        if poll(&mut fds, left.min(2000)) > 0 {
            // A dead descriptor is readable for ever and delivers nothing;
            // with the switch's, nothing could wake the device. Reopen it
            // here, not only in the main loop, before the next suspend.
            for (i, k) in keys.iter_mut().enumerate() {
                if fds[i].revents & POLL_BAD != 0 {
                    let r = k.reopen();
                    if let Some(log) = log {
                        let outcome = r.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e.to_string());
                        log.line(&format!("key device {} error (revents {:#x}) while asleep: reopen {outcome}", k.path(), fds[i].revents));
                    }
                    fds[i].revents = 0;
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            if fifo.is_some() && fds[fifo_i].revents & POLL_BAD != 0 {
                fds[fifo_i].revents = 0;
                std::thread::sleep(Duration::from_millis(50));
            }
            for (i, k) in keys.iter_mut().enumerate() {
                if fds[i].revents != 0 {
                    raw.clear();
                    k.read_events(&mut raw);
                    if let Some(log) = log {
                        for e in raw.iter().filter(|e| e.kind == 1) {
                            log.line(&format!("  key code={} value={} at +{} ms", e.code, e.value, started.elapsed().as_millis()));
                        }
                    }
                    // Presses only: the release of the slide that put the
                    // device to sleep can arrive late and must not abort it.
                    if raw.iter().any(input::wakes) {
                        let cover = raw.iter().any(input::cover_opened);
                        return Wake::Switch { after_ms: started.elapsed().as_millis() as u32, cover };
                    }
                }
            }
            if let Some(f) = fifo.as_mut() {
                if fds[fifo_i].revents != 0 {
                    f.read_lines(status_lines);
                    if !status_lines.is_empty() {
                        return Wake::Status;
                    }
                }
            }
        }
        if last_power.elapsed() >= Duration::from_secs(2) {
            last_power = Instant::now();
            if sys::usb_powered() != powered_before {
                return Wake::Power;
            }
        }
    }
}

/// A reason to be awake that has arrived already (a power-switch press, a
/// udev status line, a change of external power), without waiting and
/// without a watchdog phase of its own: for checks between the steps of
/// work done while the device looks asleep (the upkeep).
fn wake_pending(keys: &mut [Device], fifo: &mut Option<StatusFifo>, status_lines: &mut Vec<String>, powered_before: Option<bool>) -> Wake {
    let mut fds: Vec<libc::pollfd> = keys.iter().map(|k| libc::pollfd { fd: k.fd(), events: libc::POLLIN, revents: 0 }).collect();
    let fifo_i = fds.len();
    if let Some(f) = fifo.as_ref() {
        fds.push(libc::pollfd { fd: f.fd(), events: libc::POLLIN, revents: 0 });
    }
    if poll(&mut fds, 0) > 0 {
        let mut raw = Vec::new();
        for (i, k) in keys.iter_mut().enumerate() {
            // A dead descriptor (POLLERR alone) is left to the sleep loop.
            if fds[i].revents & libc::POLLIN != 0 {
                raw.clear();
                k.read_events(&mut raw);
                if raw.iter().any(input::wakes) {
                    return Wake::Switch { after_ms: 0, cover: raw.iter().any(input::cover_opened) };
                }
            }
        }
        if let Some(f) = fifo.as_mut() {
            if fds[fifo_i].revents & libc::POLLIN != 0 {
                f.read_lines(status_lines);
                if !status_lines.is_empty() {
                    return Wake::Status;
                }
            }
        }
    }
    if sys::usb_powered() != powered_before {
        return Wake::Power;
    }
    Wake::None
}

fn drain_inputs(keys: &mut [Device], touch: &mut Option<Touch>) {
    let mut raw = Vec::new();
    for k in keys.iter_mut() {
        raw.clear();
        k.read_events(&mut raw);
    }
    if let Some(t) = touch {
        raw.clear();
        t.dev.read_events(&mut raw);
    }
}

/// The clock on the sleep screen: the face as last drawn, and the minute
/// it shows.
struct ClockSleep {
    canvas: Canvas,
    layout: clock::Layout,
    minute: i64,
    day: i64,
}

impl ClockSleep {
    /// Draw the whole face with a full refresh; `None` when the clock is
    /// not chosen, not set, or has no type to draw with.
    fn start(app: &App, fb: &mut Framebuffer, log: &Log) -> Option<ClockSleep> {
        if !app.sleep_clock() {
            return None;
        }
        let now = app.now?;
        let a = clock::assets::embedded()?;
        let layout = app.clock_layout();
        let mut canvas = Canvas::new(fb.width, fb.height);
        let t = Instant::now();
        {
            let _phase = watchdog::enter(Phase::Render, 0);
            clock::draw(&mut canvas, &a, &app.clock_face(now, sys::battery_percent()), &layout);
        }
        fb.blit(&clock::to_gray16(&canvas, &layout));
        let _ = fb.refresh(true, fb::WAVEFORM_GC16);
        fb.wait_previous();
        log.line(&format!("sleep clock drawn in {:.1} ms", t.elapsed().as_secs_f64() * 1e3));
        let (off, _) = app.tz().offset_at(now);
        Some(ClockSleep { canvas, layout, minute: now / 60, day: (now + off as i64).div_euclid(86_400) })
    }

    /// Unix time of the next minute boundary.
    fn next_minute(&self) -> i64 {
        (self.minute + 1) * 60
    }

    /// `tick` after the minute's alarm, which can come a moment early (the
    /// RTC counts whole seconds): wait for the minute it is for, rather
    /// than draw nothing and leave the old minute up until the next alarm.
    fn tick_alarm(&mut self, app: &App, fb: &mut Framebuffer, log: &Log) {
        if let Some(now) = net::now() {
            let left = self.next_minute() - now;
            if (1..=3).contains(&left) {
                std::thread::sleep(Duration::from_millis(left as u64 * 1000 + 50));
            }
        }
        self.tick(app, fb, log);
    }

    /// Bring the face up to date: the time box alone with the fast
    /// two-level waveform, or (a new day, or on the hour against ghosting)
    /// everything with a full refresh.
    fn tick(&mut self, app: &App, fb: &mut Framebuffer, log: &Log) {
        let Some(now) = net::now() else { return };
        if now / 60 == self.minute {
            return;
        }
        let Some(a) = clock::assets::embedded() else { return };
        let face = app.clock_face(now, sys::battery_percent());
        let (off, _) = app.tz().offset_at(now);
        let day = (now + off as i64).div_euclid(86_400);
        let full = day != self.day || face.minute == 0;
        {
            let _phase = watchdog::enter(Phase::Render, 0);
            if full {
                self.canvas.clear();
                clock::draw(&mut self.canvas, &a, &face, &self.layout);
            } else {
                clock::draw_time(&mut self.canvas, &a, &face, &self.layout);
            }
        }
        fb.blit(&clock::to_gray16(&self.canvas, &self.layout));
        let r = if full {
            fb.refresh(true, fb::WAVEFORM_GC16)
        } else {
            let t = self.layout.time;
            fb.refresh_rect(t.x.max(0) as usize, t.y.max(0) as usize, t.w as usize, t.h as usize, false, fb::WAVEFORM_DU)
        };
        if let Err(e) = r {
            log.line(&format!("clock refresh failed: {e}"));
        }
        fb.wait_previous();
        self.minute = now / 60;
        self.day = day;
    }
}

/// Wait up to `ms` for a reason to be awake, keeping the clock current
/// meanwhile (the waits are cut at minute boundaries).
#[allow(clippy::too_many_arguments)]
fn doze(
    ms: u64,
    clock: &mut Option<ClockSleep>,
    reader: &Reader,
    fb: &mut Framebuffer,
    keys: &mut [Device],
    fifo: &mut Option<StatusFifo>,
    status_lines: &mut Vec<String>,
    powered_before: Option<bool>,
    log: &Log,
) -> Wake {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        let left = end.saturating_duration_since(Instant::now()).as_millis() as u64;
        if left == 0 {
            return Wake::None;
        }
        let slice = match (clock.as_ref(), net::now()) {
            (Some(c), Some(now)) => left.min(((c.next_minute() - now).max(1) * 1000) as u64),
            _ => left,
        };
        let reason = wait_wake(keys, fifo, status_lines, powered_before, slice as i32, Some(log));
        if reason != Wake::None {
            return reason;
        }
        if let Some(c) = clock.as_mut() {
            c.tick(&reader.app, fb, log);
        }
    }
}

/// Daily upkeep before sleeping: set the clock, check for an update and,
/// when updates are automatic, stage it and reboot to install (the reader
/// then goes straight back to sleep). Nothing shows on the panel. `cancel`
/// (the power switch, a cable) stops it between steps, Wi-Fi off; returns
/// false when it did.
fn upkeep(reader: &mut Reader, online: &mut Online, log: &Log, cancel: &mut dyn FnMut() -> bool) -> bool {
    log.line("upkeep: setting the clock, checking for updates");
    let t = Instant::now();
    reader.app.start_upkeep();
    // The try, kept whatever comes of it: one that fails waits six hours.
    reader.save_state(log);
    let mut finished = true;
    while let Some(req) = reader.app.take_request() {
        if cancel() {
            while reader.app.take_request().is_some() {}
            finished = false;
            break;
        }
        let target = reader.app.join_target().clone();
        let auto = reader.app.state.time.zone == quran_core::app::ZONE_AUTO;
        match online.execute(req, &target, auto, log, &mut |_, _| {}, &mut *cancel) {
            Done::Reply(r) => {
                reader.app.now = net::now();
                if reader.app.reply(r) == Action::Save {
                    reader.save_state(log);
                }
                log.set_tz(reader.app.tz());
            }
            Done::Reboot => {
                online.wifi.down(log);
                // Woken while it staged: the reboot ends on the page.
                if !cancel() {
                    let _ = fs::write(&online.sleep_marker, "installed during sleep\n");
                }
                reader.save_state(log);
                log.line("upkeep: update staged, rebooting to install it");
                log.sync_if_dirty();
                process::exit(EXIT_REBOOT);
            }
        }
    }
    if !finished || cancel() {
        log.line("upkeep: stopped, the reader is waking");
        finished = false;
    }
    online.wifi.down(log);
    reader.app.now = net::now();
    log.dev_line(|| format!("upkeep: {} after {:.1} s", if finished { "done" } else { "stopped" }, t.elapsed().as_secs_f64()));
    finished
}

/// Show a card or the clock, suspend, and on wake-up put the page back.
/// When the kernel refuses to suspend the device dozes on the card (touch
/// ignored) and retries every 30 s until the power switch is used. With
/// the clock showing, an RTC alarm wakes the device each minute to move
/// it on (or the doze does, when suspend or the alarm fails).
///
/// The front light (Glo HD) is off while asleep: the kernel would leave it
/// on through suspend, and does not bring it back after.
#[allow(clippy::too_many_arguments)]
fn sleep_cycle(
    reader: &mut Reader,
    fb: &mut Framebuffer,
    keys: &mut [Device],
    touch: &mut Option<Touch>,
    fifo: &mut Option<StatusFifo>,
    status_lines: &mut Vec<String>,
    cards: Option<&SleepCards>,
    log: &Log,
    waveform: u32,
    why: &str,
    online: &mut Online,
) {
    reader.set_light(Some(0), log);
    sleep_cycle_lit(reader, fb, keys, touch, fifo, status_lines, cards, log, waveform, why, online);
    reader.apply_light(log);
}

/// [`sleep_cycle`] with the light as it is.
#[allow(clippy::too_many_arguments)]
fn sleep_cycle_lit(
    reader: &mut Reader,
    fb: &mut Framebuffer,
    keys: &mut [Device],
    touch: &mut Option<Touch>,
    fifo: &mut Option<StatusFifo>,
    status_lines: &mut Vec<String>,
    cards: Option<&SleepCards>,
    log: &Log,
    waveform: u32,
    why: &str,
    online: &mut Online,
) {
    log.line(&format!("{why}: sleeping"));
    // For the sleep screen, which shows it.
    reader.app.battery = sys::battery_percent();
    let asleep_at = Instant::now();
    let battery_before = if log.dev() { sys::battery_percent() } else { None };
    log.dev_line(|| sys::vitals("sleep"));
    reader.save_state(log);
    fb.wait_previous();
    reader.app.now = net::now();
    let due = match reader.app.now {
        Some(now) => reader.app.upkeep_due(now),
        // Never set, but there is a network to set it from.
        None => reader.app.caps.wifi && reader.app.wifi.is_set(),
    };
    // The sleep screen goes up at once and the upkeep runs behind it (a
    // clock that is not set shows a card until the upkeep sets it).
    let t = Instant::now();
    let mut clock = ClockSleep::start(&reader.app, fb, log);
    // The reading progress: drawn once, nothing to wake for.
    let progress = if clock.is_none() { reader.progress_frame(fb.width, fb.height) } else { None };
    let showing_progress = progress.is_some();
    if let Some(lum) = progress {
        fb.blit(&lum);
        let _ = fb.refresh(true, fb::WAVEFORM_GC16);
        fb.wait_previous();
        log.line(&format!("sleep progress drawn in {:.1} ms", t.elapsed().as_secs_f64() * 1e3));
    } else if clock.is_none() {
        let card = cards.and_then(|c| c.next()).and_then(|bytes| match reader.card_frame(&bytes) {
            Ok(lum) => Some(lum),
            Err(e) => {
                log.line(&format!("sleep card failed: {e}"));
                None
            }
        });
        match card {
            Some(lum) => {
                fb.blit(&lum);
                let _ = fb.refresh(true, fb::WAVEFORM_GC16);
                fb.wait_previous();
                log.line(&format!("sleep card drawn in {:.1} ms", t.elapsed().as_secs_f64() * 1e3));
                log_panel(fb, log);
            }
            None => show_message(fb, &["SLEEPING", "SLIDE THE POWER SWITCH TO WAKE"], false),
        }
    }
    let powered_before = sys::usb_powered();
    // What ended the upkeep early: the switch (the user wants the page
    // back), a cable or a charger. Then there is no suspend.
    let mut woke = Wake::None;
    if due {
        let mut cancel = || {
            if woke == Wake::None {
                let w = wake_pending(keys, fifo, status_lines, powered_before);
                // A press in the first two seconds is the slide that asked
                // for sleep (its events can trail), as in the main loop;
                // the cover opening is the user's at any time.
                if !(matches!(w, Wake::Switch { cover: false, .. }) && asleep_at.elapsed() < Duration::from_secs(2)) {
                    woke = w;
                }
            }
            woke != Wake::None
        };
        if upkeep(reader, online, log, &mut cancel) {
            match clock.as_mut() {
                // The clock may have been corrected.
                Some(c) => c.tick(&reader.app, fb, log),
                // Or set for the first time: now the face can show.
                None => clock = ClockSleep::start(&reader.app, fb, log),
            }
            // The progress drawn before it may have had no dates yet (the
            // clock was not set) or be a day behind: once more, with them.
            if clock.is_none() && showing_progress {
                if let Some(lum) = reader.progress_frame(fb.width, fb.height) {
                    fb.blit(&lum);
                    let _ = fb.refresh(true, fb::WAVEFORM_GC16);
                    fb.wait_previous();
                }
            }
        }
    }
    log.sync_if_dirty();
    let mut unexplained: u32 = 0;
    // Minute ticks since the last log line: every line is a write to the
    // card, so a clock that wakes 1440 times a day logs once an hour.
    let mut ticks: u32 = 0;
    let mut wifi_retried = false;
    loop {
        if woke != Wake::None {
            log.line(&format!("{woke:?} during the upkeep: awake again"));
            break;
        }
        // The switch, a USB cable and external power are honoured at every
        // stage: while the kernel winds down, right after a resume, and
        // while dozing between retries.
        let chatty = clock.is_none() || ticks.is_multiple_of(60);
        // Never suspend with the Wi-Fi driver loaded: the kernel can hang.
        // (`down` ran after the last request; this catches a driver that
        // would not unload.) Doze instead, retrying the unload once.
        if online.wifi.loaded() {
            if !wifi_retried {
                wifi_retried = true;
                online.wifi.down(log);
            }
            if online.wifi.loaded() {
                if chatty {
                    log.line("wifi driver still loaded: dozing instead of suspending");
                    log.sync_if_dirty();
                }
                let reason = doze(60_000, &mut clock, reader, fb, keys, fifo, status_lines, powered_before, log);
                if reason != Wake::None {
                    log.line(&format!("woke up while dozing: {reason:?}"));
                    break;
                }
                ticks = ticks.wrapping_add(1);
                continue;
            }
        }
        if chatty {
            log.line(if unexplained == 0 { "entering suspend" } else { "entering suspend again" });
            log.sync_if_dirty();
        }
        sys::suspend_prepare(log);
        // The stock software waits 2 s here; less and the kernel's own
        // wind-down (touch, USB) is still running when "mem" arrives. The
        // Glo HD also needs its e-ink power to settle after the last update
        // (the sleep screen just drawn, the clock's minute): suspending
        // before that is refused with EPERM, every time.
        let settle = fb.until_settled();
        if chatty && settle > Duration::from_millis(2500) {
            log.line(&format!("waiting {:.1} s for the panel's power to settle", settle.as_secs_f64()));
        }
        let wait_ms = settle.as_millis().clamp(2500, 30_000) as i32; // suspend_settle_ms is capped at 30 s
        let reason = wait_wake(keys, fifo, status_lines, powered_before, wait_ms, None);
        if reason != Wake::None {
            log.line(&format!("{reason:?} while preparing to sleep: staying awake"));
            sys::suspend_finish();
            break;
        }
        // The clock's alarm, armed last, against the RTC's own time. Too
        // close to the minute to arm for it: stay up for that minute.
        if clock.is_some() {
            if let Some(left) = sys::rtc_to_next_minute().filter(|&s| s < sys::ALARM_LEAD_S) {
                sys::suspend_finish();
                let reason = doze(left as u64 * 1000 + 1500, &mut clock, reader, fb, keys, fifo, status_lines, powered_before, log);
                if reason != Wake::None {
                    log.line(&format!("woke up while dozing: {reason:?}"));
                    break;
                }
                ticks = ticks.wrapping_add(1);
                continue;
            }
        }
        let target = match clock.is_some().then(sys::rtc_wake_next_minute) {
            None => None,
            Some(Ok(at)) => Some(at),
            Some(Err(e)) => {
                // No alarm: a suspend would stop the clock. Doze instead
                // (and log it once an hour, not every minute).
                if chatty {
                    log.line(&format!("{e}; dozing instead of suspending"));
                    log.sync_if_dirty();
                }
                sys::suspend_finish();
                let reason = doze(60_000, &mut clock, reader, fb, keys, fifo, status_lines, powered_before, log);
                if reason != Wake::None {
                    log.line(&format!("woke up while dozing: {reason:?}"));
                    break;
                }
                ticks = ticks.wrapping_add(1);
                continue;
            }
        };
        // Clear a stale "the alarm woke us" latch before sleeping.
        let _ = sys::rtc_woke_us();
        let t = Instant::now();
        let irq_before = if chatty { sys::interrupts() } else { Vec::new() };
        let entered = sys::suspend_enter(log);
        sys::suspend_finish();
        if clock.is_some() {
            // The kernel's own restore of the wall clock drifts each time.
            sys::clock_from_rtc();
        }
        match entered {
            Ok(()) => {
                // This kernel sometimes comes straight back from suspend with
                // nothing having happened (KOReader guards against the same).
                // A real wake-up shows a power-switch event, a status line
                // from udev or a change of external power within a moment.
                let slept_ms = t.elapsed().as_millis();
                if chatty {
                    // The lines that fired include the one that woke us; the
                    // kernel itself never says.
                    log.line(&format!("irqs over suspend: {}", sys::interrupts_diff(&irq_before, &sys::interrupts())));
                }
                // Was it the clock's alarm? The NTX latch says so where the
                // kernel has it; else the RTC is at the target (a switch
                // slide long after a missed alarm is the user's).
                let alarm = target.is_some_and(|at| match sys::rtc_woke_us() {
                    Some(latch) => latch,
                    None => sys::rtc_read().is_some_and(|now| (at - 5..=at + 5).contains(&now)),
                });
                let reason = wait_wake(keys, fifo, status_lines, powered_before, if alarm { 600 } else { 1500 }, if chatty { Some(log) } else { None });
                // NTX kernels report a power-key press after every resume,
                // whatever woke the device: it is already queued when the
                // wait starts (logged at +0 ms). A press that arrives later
                // in the wait is the user's, however short the sleep was;
                // treating it as noise made the switch look dead. A cable
                // or a power change is always real. After the clock's alarm
                // a press at once is that queued one, not the user's. The
                // cover opening is never synthetic, whenever it comes.
                let genuine = match reason {
                    Wake::None => false,
                    Wake::Switch { cover: true, .. } => true,
                    Wake::Switch { after_ms, .. } => after_ms > 400 || (!alarm && slept_ms >= 5000),
                    Wake::Status | Wake::Power => true,
                };
                if genuine {
                    log.line(&format!("woke up after {} s: {reason:?} ({} status lines)", slept_ms / 1000, status_lines.len()));
                    log.sync_if_dirty();
                    break;
                }
                if alarm {
                    // Move the time on and sleep again at once.
                    if let Some(c) = clock.as_mut() {
                        c.tick_alarm(&reader.app, fb, log);
                    }
                    ticks = ticks.wrapping_add(1);
                    unexplained = 0;
                    continue;
                }
                unexplained += 1;
                log.line(&format!("unexplained wake-up after {slept_ms} ms ({unexplained}, saw {reason:?})"));
                if unexplained <= 3 {
                    for l in sys::dmesg_tail(60) {
                        log.line(&format!("dmesg: {l}"));
                    }
                }
                // Keep the evidence even if the next attempt never returns.
                log.sync_if_dirty();
                // Back off before trying again; the card stays on screen,
                // so the device looks asleep and the switch still wakes it.
                let delay_s = match unexplained {
                    1 => 2,
                    2 => 4,
                    3 => 8,
                    4..=6 => 15,
                    _ => 60,
                };
                let reason = doze(delay_s * 1000, &mut clock, reader, fb, keys, fifo, status_lines, powered_before, log);
                if reason != Wake::None {
                    log.line(&format!("woke up while dozing: {reason:?}"));
                    break;
                }
            }
            Err(e) => {
                log.line(&format!("suspend refused: {e}; dozing (retry in 30 s; switch, cable or charger wakes)"));
                log.sync_if_dirty();
                let reason = doze(30_000, &mut clock, reader, fb, keys, fifo, status_lines, powered_before, log);
                if reason != Wake::None {
                    log.line(&format!("woke up while dozing: {reason:?}"));
                    break;
                }
            }
        }
    }
    if clock.is_some() {
        sys::rtc_wake_clear();
    }
    // Whatever the wake-up press produced is not a page turn.
    std::thread::sleep(Duration::from_millis(150));
    drain_inputs(keys, touch);
    log.dev_line(|| {
        let pct = |b: Option<u8>| b.map(|b| format!("{b}%")).unwrap_or_else(|| "?".into());
        format!("slept {} s: battery {} -> {}", asleep_at.elapsed().as_secs(), pct(battery_before), pct(sys::battery_percent()))
    });
    reader.app.now = net::now();
    reader.redraw(fb, waveform, log);
}

/// Wi-Fi, the update server and the release the last check found.
struct Online {
    wifi: net::Wifi,
    client: Option<rahl_net::Client>,
    manifest: Option<rahl_ota::Manifest>,
    pack_version: u16,
    /// Written before rebooting to install an update found during sleep,
    /// so the reader goes back to sleep after the reboot.
    sleep_marker: PathBuf,
}

/// The outcome of a request.
enum Done {
    Reply(Reply),
    /// An update is staged: reboot so rcS installs it.
    Reboot,
}

impl Online {
    fn client(&self) -> Result<&rahl_net::Client, String> {
        self.client.as_ref().ok_or_else(|| "No update server is configured (update_server in rahl.cfg).".to_string())
    }

    fn run(&mut self, req: Request, target: &WifiConfig, zone_auto: bool, log: &Log, progress: &mut dyn FnMut(u64, u64), cancel: &mut dyn FnMut() -> bool) -> Result<Done, String> {
        let _phase = watchdog::enter(Phase::Net, 0);
        if req != Request::Scan {
            if !target.is_set() {
                return Err("No Wi-Fi network is set up.".into());
            }
            self.wifi.join(log, target, cancel)?;
        }
        Ok(match req {
            Request::Scan => Done::Reply(Reply::Networks(self.wifi.scan(log)?)),
            Request::Join => Done::Reply(Reply::Joined),
            Request::SyncTime => {
                let before = net::now_ms();
                let t = Instant::now();
                let (ms, source, st) = rahl_net::sync_time(self.client()?, zone_auto).map_err(|e| format!("Could not reach a time server: {e}"))?;
                log.line(&format!("clock: {ms} ms from {source:?}, zone {:?}", st.as_ref().and_then(|s| s.tz.clone())));
                // How far the clock the RTC kept had drifted since it was last set.
                if let Some(b) = before {
                    log.line(&format!("clock: moved by {:+} ms against the RTC", ms - (b + t.elapsed().as_millis() as i64)));
                }
                if !net::set_clock(log, ms) {
                    return Err("The clock chip did not take the time; try again.".into());
                }
                let zone = st.and_then(|s| Some((s.tz?, s.posix?)));
                Done::Reply(Reply::Time { utc: ms / 1000, zone })
            }
            Request::CheckUpdate => {
                let (info, m) = net::check_update(self.client()?, self.pack_version, log)?;
                self.manifest = m;
                Done::Reply(Reply::Update(info))
            }
            Request::Install => {
                if self.manifest.is_none() {
                    let (_, m) = net::check_update(self.client()?, self.pack_version, log)?;
                    self.manifest = m;
                }
                let m = self.manifest.clone().ok_or("There is no newer version to install.")?;
                net::stage_update(self.client()?, &m, log, &mut *progress)?;
                Done::Reboot
            }
        })
    }

    fn execute(&mut self, req: Request, target: &WifiConfig, zone_auto: bool, log: &Log, progress: &mut dyn FnMut(u64, u64), cancel: &mut dyn FnMut() -> bool) -> Done {
        let t = Instant::now();
        let done = match self.run(req, target, zone_auto, log, progress, cancel) {
            Ok(d) => d,
            Err(why) => {
                log.line(&format!("{req:?} failed: {why}"));
                Done::Reply(Reply::Failed(why))
            }
        };
        log.dev_line(|| format!("{req:?}: {:.1} s", t.elapsed().as_secs_f64()));
        done
    }
}

/// Do the requests the app made (one may lead to the next, e.g. joining
/// then setting the clock), redrawing as answers arrive; Wi-Fi goes off
/// once none is left.
fn serve_requests(reader: &mut Reader, fb: &mut Framebuffer, online: &mut Online, log: &Log, waveform: u32) {
    let mut any = false;
    while let Some(req) = reader.app.take_request() {
        any = true;
        let target = reader.app.join_target().clone();
        let auto = reader.app.state.time.zone == quran_core::app::ZONE_AUTO;
        let done = {
            let mut progress = |done: u64, total: u64| {
                reader.app.reply(Reply::Progress { done, total });
                if let Ok(lum) = reader.frame() {
                    fb.blit(&lum);
                    let _ = fb.refresh(false, waveform);
                }
            };
            online.execute(req, &target, auto, log, &mut progress, &mut || false)
        };
        match done {
            Done::Reply(r) => {
                reader.app.now = net::now();
                if reader.app.reply(r) == Action::Save {
                    reader.save_state(log);
                }
                log.set_tz(reader.app.tz());
                match reader.frame() {
                    Ok(lum) => {
                        fb.blit(&lum);
                        let _ = fb.refresh(false, waveform);
                    }
                    Err(e) => log.line(&format!("render error: {e}")),
                }
            }
            Done::Reboot => {
                online.wifi.down(log);
                reader.save_state(log);
                show_message(fb, &["UPDATE READY", "RESTARTING TO INSTALL IT", "THIS TAKES A FEW MINUTES"], false);
                log.line("update staged: asking the launcher to reboot");
                log.sync_if_dirty();
                process::exit(EXIT_REBOOT);
            }
        }
    }
    if any {
        online.wifi.down(log);
    }
}

/// Diagnostics: show a gray ramp, then mark every tap and log raw/mapped
/// coordinates and key codes for 30 s.
fn probe(mut fb: Framebuffer, touch: Option<Touch>, mut keys: Vec<Device>, log: &Log) {
    let (w, h) = (fb.width, fb.height);
    let mut canvas = Canvas::new(w, h);
    for i in 0..16 {
        canvas.fill_rect((i * w / 16) as i32, 40, (w / 16) as i32 + 1, 60, (i * 17) as u8);
    }
    uifont::draw_text_centered(&mut canvas, "RAHL PROBE", (w / 2) as i32, 130, 4, 255);
    uifont::draw_text_centered(&mut canvas, "TAP THE CORNERS", (w / 2) as i32, 180, 3, 255);
    canvas.stroke_rect(0, 0, w as i32, h as i32, 2, 255);
    let lum = to_gray(&canvas, &ToneCurve::default(), 16);
    fb.blit(&lum);
    let _ = fb.refresh(true, fb::WAVEFORM_GC16);
    log.line(&fb.describe());
    if let Some(t) = &touch {
        log.line(&t.describe());
    }
    let mut touch = touch;
    let end = Instant::now() + Duration::from_secs(30);
    let mut raw = Vec::new();
    let mut gestures = Vec::new();
    while Instant::now() < end {
        let mut fds = Vec::new();
        if let Some(t) = &touch {
            fds.push(libc::pollfd { fd: t.dev.fd(), events: libc::POLLIN, revents: 0 });
        }
        for k in &keys {
            fds.push(libc::pollfd { fd: k.fd(), events: libc::POLLIN, revents: 0 });
        }
        if poll(&mut fds, 500) <= 0 {
            continue;
        }
        if let Some(t) = &mut touch {
            raw.clear();
            t.dev.read_events(&mut raw);
            for e in &raw {
                log.line(&format!("touch raw type={} code={:#x} value={}", e.kind, e.code, e.value));
            }
            gestures.clear();
            t.process(&raw, &mut gestures);
            for g in &gestures {
                log.line(&format!("gesture {g:?} (last raw {:?})", t.last_raw));
                if let Gesture::Tap { x, y } = g {
                    canvas.fill_rect(*x as i32 - 8, *y as i32 - 8, 16, 16, 255);
                    let lum = to_gray(&canvas, &ToneCurve::default(), 16);
                    fb.blit(&lum);
                    let _ = fb.refresh(false, fb::WAVEFORM_GC16);
                }
            }
        }
        for k in keys.iter_mut() {
            raw.clear();
            k.read_events(&mut raw);
            for e in &raw {
                log.line(&format!("key type={} code={} value={}", e.kind, e.code, e.value));
            }
        }
    }
    log.line("probe done");
}

/// Consecutive failures of one input device. A dead descriptor is expected
/// after some resumes, so a reopen that then works for a minute does not
/// count against the limit; only a device that keeps dying is given up.
struct Flaky {
    count: u32,
    last: Option<Instant>,
}

impl Flaky {
    const QUIET: Duration = Duration::from_secs(60);

    fn new() -> Self {
        Flaky { count: 0, last: None }
    }

    /// Forget past failures (after a resume: `Instant` does not advance
    /// through suspend, so the quiet minute cannot be measured across it).
    fn reset(&mut self) {
        self.count = 0;
        self.last = None;
    }

    /// Record a failure; returns how many in a row.
    fn hit(&mut self) -> u32 {
        if self.last.map(|t| t.elapsed() > Self::QUIET).unwrap_or(true) {
            self.count = 0;
        }
        self.count += 1;
        self.last = Some(Instant::now());
        self.count
    }
}

/// Open the key devices: `auto` = every event device except the touch panel.
fn open_keys(spec: &str, touch_dev: &str, log: &Log) -> Vec<(String, Device)> {
    let paths: Vec<String> = if spec == "auto" {
        sys::input_devices().into_iter().map(|(p, _)| p).filter(|p| p != touch_dev).collect()
    } else {
        spec.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    };
    let mut out = Vec::new();
    for p in paths {
        match Device::open(&p) {
            Ok(d) => {
                log.line(&format!("keys: {p}"));
                out.push((p, d));
            }
            Err(e) => log.line(&format!("key device {p} unavailable: {e}")),
        }
    }
    if out.is_empty() {
        log.line("no key device: the power switch will not be seen");
    }
    out
}

/// Arm the hang detector (see `watchdog`). From here on a step that blocks
/// for too long, or a loop that spins, restarts the reader: the user gets
/// a message instead of a dead screen and the log says which step it was.
/// The launcher watches the heartbeat file for the one case this cannot
/// handle, the main thread stuck inside the kernel.
fn start_watchdog(cfg: &Config, log: &Log) {
    let (log_path, t0, stamper) = log.path_and_start();
    let fb_path = cfg.get("fb", "/dev/fb0");
    let budget = Duration::from_secs(cfg.get_u32("watchdog_s", DEFAULT_WATCHDOG_S).max(5) as u64);
    // With log=0 the watchdog's lines go to stderr only, like the rest.
    let log_path = log.enabled().then_some(log_path);
    let slow_log = log_path.clone();
    let slow_stamper = stamper.clone();
    watchdog::start(watchdog::Hooks {
        budget,
        // The developer log hears of every step over half a second.
        slow_after: log.dev().then(|| Duration::from_millis(500)),
        heartbeat: Some(PathBuf::from(HEARTBEAT)),
        on_slow: Box::new(move |f| {
            // The watchdog thread never writes anything itself: stderr may
            // be a file on the card too.
            let (p, st, msg) = (slow_log.clone(), slow_stamper.clone(), format!("watchdog: slow: {}", f.describe()));
            let _ = std::thread::Builder::new()
                .stack_size(32 * 1024)
                .spawn(move || sys::append_line(p.as_deref(), t0, &st, &msg));
        }),
        on_fire: Box::new(move |f| {
            // The log line and the sync run on a thread of their own: if
            // the card is what is stuck they never return and must not
            // stop the restart.
            let msg = format!("watchdog: main thread {}; restarting", f.describe());
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = std::thread::Builder::new().stack_size(32 * 1024).spawn(move || {
                sys::append_line(log_path.as_deref(), t0, &stamper, &msg);
                unsafe { libc::sync() };
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(Duration::from_secs(3));
            // The panel is the one channel that does not go through the
            // card; it gets a budget too, in case the controller is the
            // problem.
            let (tx, rx) = std::sync::mpsc::channel();
            let line = f.panel_line();
            let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || {
                if let Ok(mut fb) = Framebuffer::open(&fb_path, "none") {
                    show_message(&mut fb, &["RAHL", &line, "RESTARTING"], false);
                }
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(Duration::from_secs(6));
            process::exit(EXIT_WATCHDOG);
        }),
    });
}

/// The kiosk reader: `--base DIR`, `probe` (panel and touch diagnostics),
/// `message LINE...` (a launcher's note on the panel). Otherwise it opens
/// the panel, touch and keys, the pack and the state, and runs the event
/// loop: page turns and menus, sleep and the daily upkeep, USB.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut base = PathBuf::from(DEFAULT_BASE);
    let mut do_probe = false;
    let mut message: Option<Vec<String>> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--base" if i + 1 < args.len() => {
                base = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "probe" => do_probe = true,
            "message" => {
                message = Some(args[i + 1..].to_vec());
                break;
            }
            other => eprintln!("ignoring argument {other}"),
        }
        i += 1;
    }
    let cfg = Config::load(&base.join("rahl.cfg"));
    if let Some(lines) = message {
        // The launcher announces each step of a reboot this way: the panel
        // keeps the last message through a kernel hang, so it names the
        // step that hung. The card may already be unmounted, so no log.
        let lines: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
        match Framebuffer::open(&cfg.get("fb", "/dev/fb0"), &cfg.get("rotate", "auto")) {
            Ok(mut fb) => show_message(&mut fb, &lines, false),
            Err(e) => eprintln!("framebuffer: {e}"),
        }
        return;
    }
    let log = Log::new(&base.join("rahl.log"), cfg.get("log", "1") == "1", cfg.get("devlog", "0") == "1");
    log.line(&format!("rahl start, base {}", base.display()));
    if log.dev() {
        log.line("developer log on");
    }
    start_watchdog(&cfg, &log);
    for l in sys::diagnostics() {
        log.line(&l);
    }

    let mut fb = match Framebuffer::open(&cfg.get("fb", "/dev/fb0"), &cfg.get("rotate", "auto")) {
        Ok(fb) => Some(fb),
        Err(e) => fail(&mut None, &log, &format!("framebuffer: {e}"), 2),
    };
    log.line(&fb.as_ref().unwrap().describe());
    let (w, h) = {
        let f = fb.as_ref().unwrap();
        (f.width, f.height)
    };
    let touch_dev = cfg.get("touch_dev", "/dev/input/event1");
    let touch_map = TouchMap::parse(&cfg.get("touch", "swapxy,mirrorx"));
    let touch = match Touch::open(&touch_dev, touch_map, w, h) {
        Ok(t) => {
            log.line(&t.describe());
            Some(t)
        }
        Err(e) => {
            log.line(&format!("touch device unavailable: {e}"));
            None
        }
    };
    let (mut key_paths, keys): (Vec<String>, Vec<Device>) = open_keys(&cfg.get("keys_dev", "auto"), &touch_dev, &log).into_iter().unzip();
    if do_probe {
        probe(fb.take().unwrap(), touch, keys, &log);
        return;
    }
    let mut touch = touch;
    let mut keys = keys;
    let mut touch_errors = Flaky::new();
    let mut key_errors: Vec<Flaky> = keys.iter().map(|_| Flaky::new()).collect();

    let mut fifo = match StatusFifo::open("/tmp/nickel-hardware-status") {
        Ok(f) => Some(f),
        Err(e) => {
            log.line(&format!("hardware status fifo unavailable: {e}"));
            None
        }
    };

    // Pack and state.
    let pack_dir = base.join("quran");
    let _phase = watchdog::enter(Phase::Read, 0);
    let idx_bytes = match fs::read(pack_dir.join("pack.idx")) {
        Ok(b) => b,
        Err(e) => fail(&mut fb, &log, &format!("NO PACK: {e}"), 3),
    };
    let pages_bin = match fs::read(pack_dir.join("pages.bin")) {
        Ok(b) => b,
        Err(e) => fail(&mut fb, &log, &format!("NO PAGES: {e}"), 3),
    };
    let mut paths: Vec<(u16, String)> = match PackIndex::parse(&idx_bytes) {
        Ok(idx) => idx.fonts().map(|f| (f.id, f.path)).collect(),
        Err(e) => fail(&mut fb, &log, &format!("BAD PACK: {e:?}"), 3),
    };
    let cards = if cfg.get("sleep_card", "1") == "1" {
        SleepCards::open(&pack_dir, &base, w, h, &log).map(|(c, fonts)| {
            paths.extend(fonts);
            c
        })
    } else {
        None
    };
    let state_path = base.join("state.txt");
    let mut state = fs::read_to_string(&state_path).map(|t| Persisted::from_text(&t)).unwrap_or_default();
    drop(_phase);
    let mut app = App::new(state.clone());
    {
        let idx = PackIndex::parse(&idx_bytes).unwrap();
        if idx.page_loc(state.page).map(|l| l.len == 0).unwrap_or(true) {
            state.page = (1..=PAGE_COUNT).find(|&p| idx.page_loc(p).map(|l| l.len > 0).unwrap_or(false)).unwrap_or(1);
            app = App::new(state.clone());
        }
    }
    let model = sys::Model::detect(w, h);
    log.line(&format!("model {model:?}"));
    let _ = USB_PRODUCT.set(model.usb_product());
    if let Some(f) = fb.as_mut() {
        f.power_settle = Duration::from_millis(cfg.get_u32("suspend_settle_ms", model.suspend_settle_ms()).min(30_000) as u64);
    }
    // The layout made for the panel: the Glo HD's (the Mini's scaled to its
    // 1072 px) on any panel that wide, else the Mini's.
    let mut layout = if model == sys::Model::GloHd || w.min(h) >= 1000 { LayoutConfig::kobo_glohd() } else { LayoutConfig::kobo_mini() };
    layout.width = w as u32;
    layout.height = h as u32;
    app.cfg = layout;
    // A front light (brightness only) on the Glo HD; Mode B is not rendered
    // by this build. Both have Wi-Fi and an RTC: the clock and updates.
    app.caps = Caps { frontlight: model.frontlight(), warmth: false, reflow: false, sideways: false, wifi: true, clock: true, stock_slot: false, usb_update: false, buttons_only: false, gray_test: false };
    app.firmware = (rahl_ota::VERSION, rahl_ota::BUILD);
    let wifi_path = base.join("wifi.txt");
    app.wifi = fs::read_to_string(&wifi_path).map(|t| WifiConfig::from_text(&t)).unwrap_or_default();
    app.now = net::now();
    app.battery = sys::battery_percent();
    log.set_tz(app.tz());
    let pack_version = PackIndex::parse(&idx_bytes).map(|i| i.version()).unwrap_or(0);
    let server = cfg.get("update_server", rahl_net::DEFAULT_SERVER);
    let client = rahl_net::Client::new(&server, &format!("rahl-kobo/{}", rahl_ota::VERSION));
    if client.is_none() {
        log.line(&format!("update_server {server:?} is not a URL"));
    }
    let mut online = Online { wifi: net::Wifi::from_env(), client, manifest: None, pack_version, sleep_marker: base.join("sleep_after_update") };
    log.line(&format!("rahl {} build {} ({}), clock {}", rahl_ota::VERSION, rahl_ota::BUILD, rahl_ota::COMMIT, if app.now.is_some() { "set" } else { "not set" }));
    // A reader that exited in the middle of a request (the watchdog, a
    // crash) left Wi-Fi on; the first suspend must not find it loaded.
    online.wifi.down(&log);
    let mut reader = Reader {
        idx_bytes,
        pages_bin,
        fonts: FontStore::new(4),
        loader: DiskLoader { dir: pack_dir, paths },
        // Glyph bitmaps on the Glo HD are about 3.2 times the Mini's.
        cache: GlyphCache::new(cfg.get_u32("cache_kib", if w.min(h) >= 1000 { 32768 } else { 16384 }) as usize * 1024),
        app,
        state_path,
        wifi_path,
        canvas: Canvas::new(w, h),
        curve: ToneCurve { gamma: cfg.get_f32("gamma", 0.8), contrast: cfg.get_f32("contrast", 1.0), dark: false },
        threshold: cfg.get_u32("threshold", 110).min(255) as u8,
        lut: FinishLut::default(),
        frames: Vec::new(),
        failed: Vec::new(),
        job: None,
        spare: None,
        fonts_for: None,
        fonts_tried: Vec::new(),
        light: None,
        light_failed: None,
    };
    reader.apply_light(&log);
    let waveform = waveform_from(&cfg.get("waveform", "gc16"));
    let usb_script_path = cfg.get("usb_script", "/usr/local/Kobo/udev/usb");
    let idle_sleep = Duration::from_secs(cfg.get_u32("idle_sleep_min", 10) as u64 * 60);
    let usb_auto_s = cfg.get_u32("usb_auto_s", 20);
    let prompt_deadline = || (usb_auto_s > 0).then(|| Instant::now() + Duration::from_secs(usb_auto_s as u64));
    let mut fb = fb.take().unwrap();

    // First frame.
    let t = Instant::now();
    let mut refresh_ok = false;
    match reader.frame() {
        Ok(lum) => {
            fb.blit(&lum);
            match fb.refresh(true, waveform) {
                Ok(()) => refresh_ok = true,
                Err(e) => log.line(&format!("first refresh failed: {e}")),
            }
        }
        Err(e) => fail(&mut Some(fb), &log, &format!("RENDER: {e}"), 4),
    }
    // Until the first boot proves the panel refreshes and touch arrives, the
    // launcher only allows two unconfirmed boots in a row before it falls back
    // to the stock reader (where USB works) so a bad config can be fixed.
    let ok_path = base.join("ok");
    let mut confirmed = ok_path.exists();
    log.line(&format!("page {} first frame {:.1} ms", reader.app.page(), t.elapsed().as_secs_f64() * 1e3));
    log.dev_line(|| sys::vitals("boot"));

    // Rebooted to install an update found while asleep: go back to sleep,
    // once udev's replay of the plug rule at boot is over, and without
    // offering USB (overnight on a charger the prompt would end in a USB
    // drive, awake until unplugged).
    let mut sleep_first = online.sleep_marker.exists();
    let quiet_boot = sleep_first;
    if sleep_first {
        let _ = fs::remove_file(&online.sleep_marker);
        log.line("update installed during sleep: going back to sleep");
    }
    const BOOT_REPLAY: Duration = Duration::from_secs(8);

    let mut need_prefetch = true;
    let mut usb = Usb::Idle;
    let mut last_activity = Instant::now();
    let mut last_wake = Instant::now();
    let mut last_power = Instant::now() - Duration::from_secs(60);
    let mut power_pressed: Option<Instant> = None;
    let mut last_usb_poll = Instant::now();
    let mut last_vitals = Instant::now();
    let started = Instant::now();
    let mut last_plug_prompt = Instant::now() - Duration::from_secs(60);
    let mut usb_online = sys::usb_powered().unwrap_or(false);
    let mut raw: Vec<RawEvent> = Vec::new();
    let mut gestures: Vec<Gesture> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    // Taps on the page wait a moment for a second one (double tap: magnify
    // a line); double_tap_ms=0 in rahl.cfg makes them act at once.
    // The animating screen's next frame (the khatam ending), once due.
    let mut anim_due: Option<Instant> = None;
    // Panel updates of the current animation frame that failed: it is
    // shown again (up to ANIM_RETRIES) before the animation moves on.
    let mut anim_failed: u8 = 0;
    let mut taps = TapGate::new(cfg.get_u32("double_tap_ms", quran_core::gesture::DOUBLE_TAP_MS).min(1000));
    let clock_start = Instant::now();
    let clock_ms = || clock_start.elapsed().as_millis() as u32;

    // A cable already present at start (the reset-pinhole recovery path:
    // plug in, reset, wait) is offered right away.
    if usb_online && !quiet_boot {
        log.line("powered at start: offering USB");
        last_plug_prompt = Instant::now();
        usb = Usb::Prompt { deadline: prompt_deadline() };
        show_usb_prompt(&mut fb, usb_auto_s);
    }

    loop {
        let mut fds = Vec::with_capacity(3 + keys.len());
        let mut touch_i = None;
        let mut fifo_i = None;
        if let Some(t) = &touch {
            touch_i = Some(fds.len());
            fds.push(libc::pollfd { fd: t.dev.fd(), events: libc::POLLIN, revents: 0 });
        }
        let keys_i = fds.len();
        for k in &keys {
            fds.push(libc::pollfd { fd: k.fd(), events: libc::POLLIN, revents: 0 });
        }
        if let Some(f) = &fifo {
            fifo_i = Some(fds.len());
            fds.push(libc::pollfd { fd: f.fd(), events: libc::POLLIN, revents: 0 });
        }
        let mut timeout = match usb {
            Usb::Idle if need_prefetch && !taps.pending() => 0,
            Usb::Prompt { deadline: Some(d) } => d.saturating_duration_since(Instant::now()).as_millis().clamp(50, 2000) as i32,
            _ => 2000,
        };
        if let Some(p) = power_pressed {
            timeout = timeout.min((Duration::from_secs(1).saturating_sub(p.elapsed()).as_millis() as i32).max(20));
        }
        if let Some(d) = taps.due_in(clock_ms()) {
            timeout = timeout.min(d as i32 + 1);
        }
        // An animation: its first frame's wait starts after the panel has
        // taken the last (the driver's refresh runs 400-600 ms on).
        match (reader.app.frame_delay(), anim_due) {
            // A failed frame waits to be shown again, the finished one too.
            (_, Some(_)) if anim_failed > 0 => {}
            (None, _) => anim_due = None,
            (Some(ms), None) => anim_due = Some(Instant::now() + Duration::from_millis(ms as u64 + ANIM_PANEL_MS)),
            (Some(_), Some(_)) => {}
        }
        if let Some(d) = anim_due.filter(|_| usb == Usb::Idle) {
            timeout = timeout.min(d.saturating_duration_since(Instant::now()).as_millis() as i32 + 1);
        }
        watchdog::set(Phase::Idle, 0);
        let n = poll(&mut fds, timeout);
        let t_in = Instant::now();
        // A dead descriptor (the touch panel or the switch going away after a
        // resume) makes poll return at once forever: reopen it, or drop it.
        if n > 0 {
            if let Some(i) = touch_i {
                if fds[i].revents & POLL_BAD != 0 {
                    let count = touch_errors.hit();
                    log.line(&format!("touch device error (revents {:#x}, {count} in a row): reopening", fds[i].revents));
                    touch = if count <= 5 {
                        Touch::open(&touch_dev, touch_map, w, h).map_err(|e| log.line(&format!("touch device unavailable: {e}"))).ok()
                    } else {
                        log.line("touch device given up");
                        None
                    };
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
            // Highest index first: a removal then leaves the lower indices,
            // and their slots in `fds`, where they were.
            let mut recovered = false;
            for j in (0..keys.len()).rev() {
                if fds[keys_i + j].revents & POLL_BAD != 0 {
                    let count = key_errors[j].hit();
                    log.line(&format!("key device {} error (revents {:#x}, {count} in a row): reopening", key_paths[j], fds[keys_i + j].revents));
                    match Device::open(&key_paths[j]) {
                        Ok(d) if count <= 5 => keys[j] = d,
                        _ => {
                            log.line(&format!("key device {} dropped", key_paths[j]));
                            keys.remove(j);
                            key_paths.remove(j);
                            key_errors.remove(j);
                        }
                    }
                    recovered = true;
                }
            }
            if recovered {
                // The old `fds` no longer match the devices: poll again.
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        }
        let mut sleep_now = sleep_first && started.elapsed() >= BOOT_REPLAY;
        if sleep_now {
            sleep_first = false;
        }
        if let Some(p) = power_pressed {
            if p.elapsed() >= Duration::from_secs(1) {
                log.line("power switch pressed without release: sleeping");
                sleep_now = true;
                last_power = Instant::now();
                power_pressed = None;
            }
        }

        if n == 0 && !sleep_now {
            if need_prefetch && usb == Usb::Idle && !taps.pending() {
                // A slice at a time: the poll above sees any input between
                // two slices.
                need_prefetch = reader.idle_work(&log);
                continue;
            }
            if let Usb::Prompt { deadline: Some(d) } = usb {
                if Instant::now() >= d {
                    log.line("usb prompt timed out: connecting");
                    if export_storage(&mut reader, &mut fb, &log, &usb_script_path) {
                        usb = Usb::Storage;
                    } else {
                        process::exit(EXIT_RESTART);
                    }
                    continue;
                }
            }
            if last_usb_poll.elapsed() >= Duration::from_secs(2) {
                last_usb_poll = Instant::now();
                if let Some(on) = sys::usb_powered() {
                    if on != usb_online {
                        usb_online = on;
                        // The FIFO normally reports first; this only fills in
                        // a missed event (and the only path without a FIFO).
                        if on && usb == Usb::Idle && last_plug_prompt.elapsed() > Duration::from_secs(10) {
                            lines.push("usb plug add (power sensed)".into());
                        } else if !on && usb != Usb::Idle {
                            lines.push("usb plug remove (power gone)".into());
                        }
                    }
                }
            }
            if log.dev() && last_vitals.elapsed() >= Duration::from_secs(60) {
                last_vitals = Instant::now();
                log.line(&sys::vitals("awake"));
            }
            if usb == Usb::Idle {
                log.sync_if_dirty();
            }
            if !idle_sleep.is_zero() && last_activity.elapsed() >= idle_sleep && usb == Usb::Idle {
                taps.cancel();
                sleep_cycle(&mut reader, &mut fb, &mut keys, &mut touch, &mut fifo, &mut lines, cards.as_ref(), &log, waveform, "idle", &mut online);
                touch_errors.reset();
                key_errors.iter_mut().for_each(Flaky::reset);
                power_pressed = None;
                last_wake = Instant::now();
                last_power = Instant::now();
                last_activity = Instant::now();
                need_prefetch = true;
                continue;
            }
            if lines.is_empty() && !taps.pending() {
                continue;
            }
        }

        // Collect input.
        let mut events: Vec<Event> = Vec::new();
        if let (Some(i), Some(t)) = (touch_i, &mut touch) {
            if fds[i].revents != 0 {
                raw.clear();
                t.dev.read_events(&mut raw);
                gestures.clear();
                t.process(&raw, &mut gestures);
                for g in &gestures {
                    log.dev_line(|| format!("touch: {g:?} after {} ms down", t.last_hold_ms));
                    events.push(match *g {
                        Gesture::Tap { x, y } => Event::Tap { x, y },
                        Gesture::Swipe { dx } => Event::Swipe { dx },
                        Gesture::Scroll { forward } => Event::Scroll { forward },
                    });
                }
            }
        }
        for (j, k) in keys.iter_mut().enumerate() {
            if fds[keys_i + j].revents == 0 {
                continue;
            }
            raw.clear();
            k.read_events(&mut raw);
            for e in &raw {
                if e.kind != 1 {
                    continue;
                }
                if e.code == KEY_POWER {
                    log.dev_line(|| format!("power switch value {}", e.value));
                    // Sleep when the slider is released (what the stock reader
                    // does); a press without a release within a second counts
                    // too. The press that woke us is not a request to sleep.
                    if last_wake.elapsed() < Duration::from_millis(1500) || last_power.elapsed() < Duration::from_secs(2) {
                        log.line(&format!("power switch ignored (value {})", e.value));
                    } else if e.value == 0 {
                        sleep_now = true;
                        last_power = Instant::now();
                    } else {
                        power_pressed = Some(Instant::now());
                    }
                } else if e.code == KEY_COVER {
                    // The sleep cover: closed sleeps, as the stock reader does.
                    log.line(&format!("sleep cover {}", if e.value != 0 { "closed" } else { "opened" }));
                    if e.value != 0 && last_wake.elapsed() >= Duration::from_millis(1500) {
                        sleep_now = true;
                        last_power = Instant::now();
                    }
                } else {
                    log.line(&format!("key code={} value={}", e.code, e.value));
                }
            }
        }
        if let (Some(i), Some(f)) = (fifo_i, &mut fifo) {
            if fds[i].revents != 0 {
                f.read_lines(&mut lines);
            }
        }
        for l in lines.drain(..) {
            log.line(&format!("status: {l}"));
            // udev may replay the plug rule right after boot; only ignore it
            // when the power supply definitely sees no cable, or when going
            // back to sleep after an update.
            let boot_replay = started.elapsed() < BOOT_REPLAY && (quiet_boot || sys::usb_powered() == Some(false));
            if l.starts_with("usb plug add") && usb == Usb::Idle && !boot_replay {
                last_plug_prompt = Instant::now();
                usb = Usb::Prompt { deadline: prompt_deadline() };
                show_usb_prompt(&mut fb, usb_auto_s);
            } else if l.starts_with("usb plug remove") && usb != Usb::Idle {
                if usb == Usb::Storage {
                    end_storage(&mut fb, &log, &usb_script_path, &base);
                }
                usb = Usb::Idle;
                reader.redraw(&mut fb, waveform, &log);
                need_prefetch = true;
            }
        }

        // Through the double-tap gate: a tap on the page is held until a
        // second one or the end of its wait (then it is handed over here).
        let mut gated: Vec<Event> = Vec::with_capacity(events.len() + 1);
        for ev in events {
            gated.extend(taps.feed(ev, clock_ms(), reader.app.holds_taps()).into_iter().flatten());
        }
        gated.extend(taps.poll(clock_ms()));
        let events = gated;

        if sleep_now && usb == Usb::Idle {
            taps.cancel();
            sleep_cycle(&mut reader, &mut fb, &mut keys, &mut touch, &mut fifo, &mut lines, cards.as_ref(), &log, waveform, "power switch", &mut online);
            touch_errors.reset();
            key_errors.iter_mut().for_each(Flaky::reset);
            power_pressed = None;
            last_wake = Instant::now();
            last_power = Instant::now();
            last_activity = Instant::now();
            need_prefetch = true;
            continue;
        }

        if events.is_empty() {
            if usb == Usb::Idle && anim_due.is_some_and(|d| Instant::now() >= d) {
                anim_due = None;
                // The next frame, or the one whose update failed again.
                let full = if anim_failed > 0 { reader.app.frame_delay().is_none() } else { reader.app.animate() == Action::Redraw { full: true } };
                let shown = match reader.frame() {
                    Ok(lum) => {
                        fb.blit(&lum);
                        fb.refresh(full, waveform).map_err(|e| log.line(&format!("refresh failed: {e}"))).is_ok()
                    }
                    Err(e) => {
                        log.line(&format!("render error: {e}"));
                        false
                    }
                };
                log_panel(&mut fb, &log);
                if shown || anim_failed >= ANIM_RETRIES {
                    anim_failed = 0;
                } else {
                    anim_failed += 1;
                    anim_due = Some(Instant::now() + Duration::from_millis(ANIM_PANEL_MS));
                }
            }
            continue;
        }
        // Input during an animation: its next wait starts from this redraw.
        anim_due = None;
        anim_failed = 0;
        last_activity = Instant::now();
        // Someone is using it: no going back to sleep after an update.
        sleep_first = false;
        // Nothing may touch the partition while the host owns it, not even
        // the first-boot confirmation file.
        if usb == Usb::Storage {
            continue;
        }
        if !confirmed && refresh_ok {
            confirmed = true;
            let _phase = watchdog::enter(Phase::State, 0);
            let _ = fs::write(&ok_path, "panel refresh and touch input confirmed\n");
            let _ = fs::remove_file(base.join("attempts"));
            log.mark_dirty();
            log.line("install confirmed (ok file written)");
        }

        if let Usb::Prompt { .. } = usb {
            for ev in &events {
                if let Event::Tap { y, .. } = ev {
                    if (*y as usize) < h / 2 {
                        if export_storage(&mut reader, &mut fb, &log, &usb_script_path) {
                            usb = Usb::Storage;
                        } else {
                            process::exit(EXIT_RESTART);
                        }
                    } else {
                        log.line("usb declined: keep reading");
                        usb = Usb::Idle;
                        reader.redraw(&mut fb, waveform, &log);
                        need_prefetch = true;
                    }
                    break;
                }
            }
            continue;
        }

        let mut redraw: Option<bool> = None;
        reader.app.now = net::now();
        // When input comes is the device's randomness (the khatam ending's seed).
        reader.app.entropy = reader.app.entropy.rotate_left(7) ^ t_in.duration_since(clock_start).subsec_nanos() ^ clock_ms().wrapping_mul(0x9E37_79B1);
        for ev in events {
            if let Some(full) = reader.handle(ev, &log) {
                redraw = Some(redraw.unwrap_or(false) | full);
            }
        }
        reader.apply_light(&log);
        if log.dev() {
            log.set_tz(reader.app.tz());  // a zone picked on the clock screen
        }
        if let Some(full) = redraw {
            let t = Instant::now();
            let key = reader.app.frame_key();
            let hit = if reader.app.screen != Screen::Reading {
                ""
            } else if reader.frames.iter().any(|(k, _)| *k == key) {
                " (prefetched)"
            } else if reader.job.as_ref().is_some_and(|j| j.key == key) {
                " (prefetch finished)"
            } else {
                ""
            };
            match reader.frame() {
                Ok(lum) => {
                    let t_render = t.elapsed();
                    fb.blit(&lum);
                    let t_blit = t.elapsed() - t_render;
                    if let Err(e) = fb.refresh(full, waveform) {
                        log.line(&format!("refresh failed: {e}"));
                    }
                    log.line(&format!(
                        "page {} {:?} render {:.1} ms{hit} blit {:.1} ms full={}",
                        reader.app.page(),
                        reader.app.state.settings.view,
                        t_render.as_secs_f64() * 1e3,
                        t_blit.as_secs_f64() * 1e3,
                        full
                    ));
                    // From the poll that saw the input to the panel update
                    // handed to the driver (which then takes 400-600 ms).
                    log.dev_line(|| {
                        let ms = |d: Duration| d.as_secs_f64() * 1e3;
                        format!(
                            "latency: {:.1} ms from the input to the panel update (events {:.1}, render {:.1}, blit {:.1}, refresh {:.1})",
                            ms(t_in.elapsed()),
                            ms(t.duration_since(t_in)),
                            ms(t_render),
                            ms(t_blit),
                            ms(t.elapsed().saturating_sub(t_render).saturating_sub(t_blit))
                        )
                    });
                }
                Err(e) => log.line(&format!("render error: {e}")),
            }
            log_panel(&mut fb, &log);
            need_prefetch = reader.app.screen == Screen::Reading;
        }
        // Network work the last event asked for (the "working" screen is up).
        serve_requests(&mut reader, &mut fb, &mut online, &log, waveform);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Mini-sized reader on `page` of the test pack (`out/pack`, pages
    /// 1-3 as CI builds it); `None` without the pack.
    fn reader(page: u16) -> Option<Reader> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out/pack");
        let idx_bytes = fs::read(dir.join("pack.idx")).ok()?;
        let pages_bin = fs::read(dir.join("pages.bin")).ok()?;
        let paths = PackIndex::parse(&idx_bytes).ok()?.fonts().map(|f| (f.id, f.path)).collect();
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/rahl_kobo_test");
        fs::create_dir_all(&base).ok()?;
        let mut app = App::new(Persisted { page, ..Default::default() });
        app.cfg = LayoutConfig::kobo_mini();
        Some(Reader {
            idx_bytes,
            pages_bin,
            fonts: FontStore::new(4),
            loader: DiskLoader { dir, paths },
            cache: GlyphCache::new(16 << 20),
            app,
            state_path: base.join("state.txt"),
            wifi_path: base.join("wifi.txt"),
            canvas: Canvas::new(600, 800),
            curve: ToneCurve::default(),
            threshold: 110,
            lut: FinishLut::default(),
            frames: Vec::new(),
            failed: Vec::new(),
            job: None,
            spare: None,
            fonts_for: None,
            fonts_tried: Vec::new(),
            light: None,
            light_failed: None,
        })
    }

    fn quiet_log() -> Log {
        Log::new(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/rahl_kobo_test/rahl.log"), false, false)
    }

    /// `app`'s reading frame drawn from scratch by a reader of its own.
    fn fresh(app: &App) -> Rc<Vec<u8>> {
        let mut r = reader(app.page()).unwrap();
        r.app = app.clone();
        r.frame().unwrap()
    }

    #[test]
    fn neighbours_drawn_while_idle_are_the_frames_a_turn_draws() {
        let Some(mut r) = reader(2) else {
            eprintln!("out/pack missing: skipping");
            return;
        };
        let log = quiet_log();
        for look in 0..3 {
            match look {
                1 => r.app.state.settings.ink = quran_core::output::Ink::Bold,
                2 => r.app.state.settings.onebit = true,
                _ => {}
            }
            let first = r.frame().unwrap();
            if look == 0 {
                // Only the page's own font before the page is up.
                assert!(r.fonts.contains(2) && !r.fonts.contains(1) && !r.fonts.contains(3));
            }
            // Slices, with the foreground drawing a menu now and then.
            let mut slices = 0;
            while r.idle_work(&log) {
                slices += 1;
                assert!(slices < 10_000, "the idle work never ends");
                if slices % 3 == 0 {
                    r.app.screen = Screen::Menu { cursor: 0 };
                    r.frame().unwrap();
                    r.app.screen = Screen::Reading;
                    assert!(Rc::ptr_eq(&r.frame().unwrap(), &first), "the page is kept");
                }
            }
            // Fonts load a slice each the first time; later the frames
            // alone can fit one slice on a fast machine.
            assert!(slices >= if look == 0 { 2 } else { 1 }, "{slices} slices, look {look}");
            assert!(r.fonts.contains(1) && r.fonts.contains(2) && r.fonts.contains(3));
            assert_eq!(r.frames.len(), 3);
            for ev in [Event::Next, Event::Prev] {
                let app = r.turned(ev);
                assert_eq!(*r.cached(app.frame_key()).expect("made while idle"), *fresh(&app), "{ev:?}, look {look}");
            }
        }
    }

    #[test]
    fn turns_either_way_are_copies() {
        let Some(mut r) = reader(2) else { return };
        let log = quiet_log();
        r.frame().unwrap();
        while r.idle_work(&log) {}
        let next = r.cached(r.turned(Event::Next).frame_key()).unwrap();
        let before = r.app.page();
        assert!(r.handle(Event::Next, &log).is_some());
        let now = r.app.frame_key();
        assert_ne!(now.page, before);
        let shown = r.frame().unwrap();
        assert!(Rc::ptr_eq(&shown, &next), "the turn drew again");
        // The page left behind is the previous one now: still there.
        let back = r.turned(Event::Prev).frame_key();
        assert_eq!(back.page, before);
        assert!(r.cached(back).is_some());
        assert!(r.handle(Event::Prev, &log).is_some());
        let again = r.frame().unwrap();
        assert!(r.frames.iter().any(|(_, f)| Rc::ptr_eq(f, &again)));
        assert_eq!(r.app.page(), before);
        assert_eq!(*again, *fresh(&r.app));
    }

    #[test]
    fn a_turn_onto_a_half_made_frame_finishes_it() {
        let Some(mut r) = reader(2) else { return };
        r.frame().unwrap();
        let next = r.turned(Event::Next);
        let want = fresh(&next);
        // The fonts, then part of the next page.
        r.trim_frames();
        while r.neighbour_font() {}
        r.job = r.next_job();
        assert!(r.job.as_ref().is_some_and(|j| j.key == next.frame_key()));
        let mut asks = 0;
        assert!(!r.job_step(
            &mut || {
                asks += 1;
                asks > 25
            },
            None
        ));
        assert!(r.job.is_some() && r.cached(next.frame_key()).is_none());
        assert!(r.handle(Event::Next, &quiet_log()).is_some());
        let shown = r.frame().unwrap();
        assert!(r.job.is_none(), "the turn finished the half-made frame");
        assert_eq!(*shown, *want);
    }
}
