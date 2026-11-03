//! Xteink X4 family frontend of the Quran reader, as a C library.
//!
//! The firmware (`firmware/`, C++ on the FreeInk SDK) owns the hardware:
//! panel, buttons, touch, SD card, front light, sleep. Everything about
//! *what* is shown lives here: the reader state machine (`quran_core::app`),
//! font residency, the glyph cache, the next-page prefetch, the sleep card
//! and the persisted state. The two sides meet at a small C ABI:
//!
//! - exported (`midad_*`, see `firmware/include/midad.h`): open the reader,
//!   feed it an event, render the current screen as panel planes, prefetch,
//!   render a sleep card, save state;
//! - imported (`x4_*`, implemented in `firmware/src/shim.cpp`): memory,
//!   file reads/writes on the card, logging, the millisecond clock, panic.
//!
//! Paths are fixed on the card: `/quran/` holds the render pack (as built by
//! `quran-build`), `/midad/` the state, config and log. Config keys read
//! here (`/midad/midad.cfg`, `key=value`, all optional):
//!
//! ```text
//! cache_kib=3072        glyph bitmap cache budget
//! gamma=0.8 contrast=1.0  tone curve (see quran_core::output)
//! diffuse=1             4 tones by error diffusion (0 = fixed band edges)
//! gray_start=64         ink amount where light gray begins (ToneBands, diffuse=0)
//! gray_light=81 gray_dark=93  the panel's two grays as ink %, read off the gray test
//! gray_test=0           1 = a "Gray test" row in Settings (calibration screen)
//! threshold=110         1-bit threshold
//! sleep_card=1          show a hadith card while asleep (quran/hadith_480x800.bin, else quran/hadith.bin)
//! ```
//!
//! `/midad/wifi.txt` holds the Wi-Fi network (`ssid=`, `password=`), written
//! by the Wi-Fi screen or by hand; see `online` for the network C ABI.
//!
//! On the host (`--features std`, the default) the `x4_*` calls are backed by
//! `std::fs` under `out/pack` and `target/midad_host` so the whole pipeline,
//! rotation included, runs in `cargo test`.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod online;
pub mod rotate;

#[cfg(feature = "std")]
mod host;

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::ffi::CString;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, CStr};
use core::sync::atomic::{AtomicU32, Ordering};

use quran_core::app::{Action, App, Caps, Event, Persisted, Screen, View, Zoom};
use quran_core::fontstore::{FontLoader, FontStore};
use quran_core::hadith::{Card, Cards};
use quran_core::output::{pack_1bpp, planes_by, raw_planes, to_1bit, GrayLevels, Planes, ToneBands, ToneCurve, ToneMethod};
use quran_core::{uifont, Canvas, GlyphCache, LayoutConfig, TapGate};
use quran_pack::{PackIndex, PageData, PAGE_COUNT};

use rotate::{rotate_set, stride, Rotation};

// ---------------------------------------------------------------- platform

extern "C" {
    /// Allocate `size` bytes aligned to `align` (PSRAM preferred); null on failure.
    pub fn x4_alloc(size: usize, align: usize) -> *mut u8;
    pub fn x4_free(ptr: *mut u8);
    /// Size of a file on the card, or -1 if it cannot be opened.
    pub fn x4_file_size(path: *const c_char) -> i64;
    /// Read up to `len` bytes from `offset`; returns the count or -1.
    pub fn x4_file_read(path: *const c_char, offset: u32, buf: *mut u8, len: u32) -> i32;
    /// Replace a file's contents; 0 on success.
    pub fn x4_file_write(path: *const c_char, buf: *const u8, len: u32) -> i32;
    /// One log line (no trailing newline).
    pub fn x4_log(msg: *const u8, len: usize);
    pub fn x4_millis() -> u32;
    /// Show the message, then restart; never returns.
    pub fn x4_panic(msg: *const u8, len: usize) -> !;
}

#[cfg(all(not(feature = "std"), target_os = "none"))]
mod device {
    use core::alloc::{GlobalAlloc, Layout};

    struct Heap;

    unsafe impl GlobalAlloc for Heap {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            super::x4_alloc(layout.size(), layout.align())
        }
        unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
            super::x4_free(ptr)
        }
    }

    #[global_allocator]
    static HEAP: Heap = Heap;

    #[panic_handler]
    fn panic(info: &core::panic::PanicInfo) -> ! {
        // Format into a fixed buffer: the allocator may be what failed.
        struct Buf {
            b: [u8; 200],
            n: usize,
        }
        impl core::fmt::Write for Buf {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                for &c in s.as_bytes() {
                    if self.n < self.b.len() {
                        self.b[self.n] = c;
                        self.n += 1;
                    }
                }
                Ok(())
            }
        }
        let mut buf = Buf { b: [0; 200], n: 0 };
        let _ = core::fmt::write(&mut buf, format_args!("{info}"));
        unsafe { super::x4_panic(buf.b.as_ptr(), buf.n) }
    }
}

fn log(msg: &str) {
    unsafe { x4_log(msg.as_ptr(), msg.len()) }
}

fn millis() -> u32 {
    unsafe { x4_millis() }
}

fn cpath(path: &str) -> CString {
    CString::new(path).unwrap_or_default()
}

fn file_size(path: &str) -> Option<usize> {
    let p = cpath(path);
    let n = unsafe { x4_file_size(p.as_ptr()) };
    (n >= 0).then_some(n as usize)
}

/// Read `len` bytes from `offset`, or `None` if the card gives fewer.
fn read_range(path: &str, offset: usize, len: usize) -> Option<Vec<u8>> {
    let p = cpath(path);
    let mut buf = Vec::new();
    if buf.try_reserve_exact(len).is_err() {
        log(&format!("out of memory reading {path} ({len} B)"));
        return None;
    }
    buf.resize(len, 0);
    let mut done = 0;
    while done < len {
        let n = unsafe { x4_file_read(p.as_ptr(), (offset + done) as u32, buf.as_mut_ptr().add(done), (len - done) as u32) };
        if n <= 0 {
            return None;
        }
        done += n as usize;
    }
    Some(buf)
}

fn read_whole(path: &str, cap: usize) -> Option<Vec<u8>> {
    let n = file_size(path)?;
    if n > cap {
        log(&format!("{path}: {n} B exceeds the {cap} B cap"));
        return None;
    }
    read_range(path, 0, n)
}

fn write_whole(path: &str, bytes: &[u8]) -> bool {
    let p = cpath(path);
    unsafe { x4_file_write(p.as_ptr(), bytes.as_ptr(), bytes.len() as u32) == 0 }
}

// ------------------------------------------------------------------ config

const PACK_DIR: &str = "/quran";
const BASE_DIR: &str = "/midad";

struct Config {
    text: String,
}

impl Config {
    fn load() -> Config {
        let text = read_whole(&format!("{BASE_DIR}/midad.cfg"), 64 * 1024)
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        Config { text }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.text
            .lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim())
    }

    fn get_f32(&self, key: &str, default: f32) -> f32 {
        self.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }

    fn get_u32(&self, key: &str, default: u32) -> u32 {
        self.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }
}

// ------------------------------------------------------------------- fonts

struct SdLoader {
    /// font id → path relative to the pack directory.
    paths: Vec<(u16, String)>,
}

impl FontLoader for SdLoader {
    fn load(&mut self, font_id: u16) -> Option<Vec<u8>> {
        let path = self.paths.iter().find(|(id, _)| *id == font_id).map(|(_, p)| p.clone())?;
        let t = millis();
        // The largest page font is ~700 KB; nothing legitimate is near 4 MB.
        let bytes = read_whole(&format!("{PACK_DIR}/{path}"), 4 << 20);
        match &bytes {
            Some(b) => log(&format!("font {font_id} {path} {} KiB in {} ms", b.len() / 1024, millis().wrapping_sub(t))),
            None => log(&format!("font {font_id} {path} missing")),
        }
        bytes
    }
}

// ------------------------------------------------------------- sleep cards

/// The hadith card file: only its header/index stays in memory; one card is
/// read from the card each time the device goes to sleep.
struct SleepCards {
    path: String,
    prefix: Vec<u8>,
    count: u32,
    size: usize,
}

impl SleepCards {
    fn open(width: usize, height: usize) -> Option<(Self, Vec<(u16, String)>)> {
        // Cards built for this panel first (`quran-build hadith --width 480
        // --height 800`), then the generic file, whose geometry is checked.
        let sized = format!("{PACK_DIR}/hadith_{width}x{height}.bin");
        let generic = format!("{PACK_DIR}/hadith.bin");
        let (path, size) = match file_size(&sized) {
            Some(n) => (sized, n),
            None => match file_size(&generic) {
                Some(n) => (generic, n),
                None => {
                    log(&format!("no sleep cards (quran/hadith_{width}x{height}.bin missing)"));
                    return None;
                }
            },
        };
        let header = read_range(&path, 0, 32)?;
        let n = match Cards::prefix_len(&header) {
            Ok(n) => n,
            Err(e) => {
                log(&format!("bad hadith.bin header: {e:?}"));
                return None;
            }
        };
        // Untrusted input: the index must fit the file and a sane budget.
        const MAX_INDEX: usize = 1 << 20;
        if n > size || n > MAX_INDEX {
            log(&format!("bad hadith.bin: index of {n} B (file {size} B)"));
            return None;
        }
        let prefix = read_range(&path, 0, n)?;
        let cards = match Cards::parse(&prefix) {
            Ok(c) => c,
            Err(e) => {
                log(&format!("bad hadith.bin index: {e:?}"));
                return None;
            }
        };
        if cards.width() as usize != width || cards.height() as usize != height {
            log(&format!(
                "sleep cards are {}x{}, this panel is {width}x{height}: rebuild with quran-build hadith --width {width} --height {height}",
                cards.width(),
                cards.height()
            ));
            return None;
        }
        let fonts: Vec<(u16, String)> = cards.fonts().map(|f| (f.id, f.path)).collect();
        let count = cards.count();
        log(&format!("sleep cards: {count} ({n} B index)"));
        Some((SleepCards { path, prefix, count, size }, fonts))
    }

    /// The next card in a fixed shuffled order (a prime stride walks every
    /// card before repeating); the position persists across restarts.
    fn next(&self) -> Option<Vec<u8>> {
        if self.count == 0 {
            return None;
        }
        let seq_path = format!("{BASE_DIR}/sleep.seq");
        let seq: u32 = read_whole(&seq_path, 64)
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let idx = ((seq as u64 * 7919) % self.count as u64) as u32;
        write_whole(&seq_path, format!("{}\n", seq.wrapping_add(1)).as_bytes());
        let cards = Cards::parse(&self.prefix).ok()?;
        let (off, len) = cards.card_span(idx).ok()?;
        const MAX_CARD: usize = 1 << 20;
        if len > MAX_CARD || off.saturating_add(len) > self.size {
            return None;
        }
        read_range(&self.path, off, len)
    }
}

// ------------------------------------------------------------------ frames

/// One rendered screen as the panel takes it (packed 1 bpp, before the
/// turn onto the panel), portrait or sideways.
#[derive(Clone)]
enum Frame {
    /// Four tones: B/W base plus the two gray masks (overlay encoding).
    Gray(Planes),
    /// 1 = white.
    Bw { width: usize, height: usize, bits: Vec<u8> },
}

impl Frame {
    fn size(&self) -> (usize, usize) {
        match self {
            Frame::Gray(p) => (p.width, p.height),
            Frame::Bw { width, height, .. } => (*width, *height),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FrameKey {
    page: u16,
    view: View,
    /// Sideways off / left / right, and the third shown.
    sideways: u8,
    third: u8,
    onebit: bool,
    /// Frame style and ink weight, both baked into a rendered frame.
    frame: u8,
    ink: u8,
    /// The magnified line, if one is.
    zoom: Option<Zoom>,
}

/// Capability bits passed to `midad_open`.
pub const CAP_FRONTLIGHT: u32 = 1;
pub const CAP_REFLOW: u32 = 2;
/// The panel can show the two gray tones (4-tone output).
pub const CAP_GRAY: u32 = 4;
/// A touch screen (else the keyboard shows a cursor for the buttons).
pub const CAP_TOUCH: u32 = 8;
/// The other app slot holds the stock firmware: an update replaces it.
pub const CAP_STOCK_SLOT: u32 = 16;
/// Wi-Fi for the clock and updates.
pub const CAP_WIFI: u32 = 32;
/// An RTC keeps time through deep sleep (the sleep clock).
pub const CAP_CLOCK: u32 = 64;

pub struct Reader {
    idx_bytes: Vec<u8>,
    /// Size of `quran/pages.bin`; page records are read from it on demand
    /// (a few KB each) rather than holding 1.6 MB that a boot has to wait for.
    pages_len: usize,
    fonts: FontStore,
    loader: SdLoader,
    cache: GlyphCache,
    app: App,
    canvas: Canvas,
    curve: ToneCurve,
    bands: ToneBands,
    method: ToneMethod,
    levels: GrayLevels,
    threshold: u8,
    gray: bool,
    width: usize,
    height: usize,
    /// Rendered reading frames for the current page and its neighbours, so
    /// a turn in either direction (and a turn back) costs no render.
    /// Shared, so a cached frame goes to the panel without a copy.
    frames: Vec<(FrameKey, Rc<Frame>)>,
    /// Neighbours whose render failed (a record outside a truncated
    /// pages.bin, a card read error): not retried until a turn moves on.
    failed: Vec<FrameKey>,
    /// The page whose neighbour fonts the prefetch last loaded.
    fonts_for: Option<u16>,
    cards: Option<SleepCards>,
    dirty: bool,
    /// Update channel identity: this device's id and the pack it reads.
    device: String,
    pack_version: u16,
    /// The newer release the last check verified.
    manifest: Option<midad_ota::Manifest>,
    /// SHA-256 and byte count of an install download in progress.
    hasher: Option<(midad_ota::Hasher, u64)>,
    /// Fingerprints of pack.idx and midad.cfg, for `midad_wake_key`.
    pack_hash: u64,
    cfg_hash: u64,
    /// Taps on the page wait for a possible second one (double tap).
    taps: TapGate,
    /// The last page record read, for the magnifier's line steps.
    record: Option<(u16, Vec<u8>)>,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a, 64 bit: a cheap fingerprint, not a security hash.
fn fnv64(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

static mut LAST_ERROR: [u8; 128] = [0; 128];

fn set_error(msg: &str) {
    log(msg);
    // Single-threaded firmware; the C side reads this right after a failure.
    unsafe {
        let buf = &mut *core::ptr::addr_of_mut!(LAST_ERROR);
        let n = msg.len().min(buf.len() - 1);
        buf[..n].copy_from_slice(&msg.as_bytes()[..n]);
        buf[n] = 0;
    }
}

impl Reader {
    fn open(caps: u32) -> Result<Reader, String> {
        let cfg = Config::load();
        let (width, height) = (480usize, 800usize);
        let t = millis();
        let idx_bytes = read_whole(&format!("{PACK_DIR}/pack.idx"), 4 << 20).ok_or("NO PACK: quran/pack.idx")?;
        let pages_len = file_size(&format!("{PACK_DIR}/pages.bin")).ok_or("NO PAGES: quran/pages.bin")?;
        let mut paths: Vec<(u16, String)> = match PackIndex::parse(&idx_bytes) {
            Ok(idx) => idx.fonts().map(|f| (f.id, f.path)).collect(),
            Err(e) => return Err(format!("BAD PACK: {e:?}")),
        };
        log(&format!("pack read: idx {} KiB, pages.bin {} KiB, {} fonts, {} ms", idx_bytes.len() / 1024, pages_len / 1024, paths.len(), millis().wrapping_sub(t)));
        let cards = if cfg.get_u32("sleep_card", 1) == 1 {
            SleepCards::open(width, height).map(|(c, fonts)| {
                paths.extend(fonts);
                c
            })
        } else {
            None
        };
        let state_path = format!("{BASE_DIR}/state.txt");
        let mut state = read_whole(&state_path, 64 * 1024)
            .and_then(|b| String::from_utf8(b).ok())
            .map(|t| Persisted::from_text(&t))
            .unwrap_or_default();
        {
            let idx = PackIndex::parse(&idx_bytes).map_err(|e| format!("{e:?}"))?;
            if idx.page_loc(state.page).map(|l| l.len == 0).unwrap_or(true) {
                state.page = (1..=PAGE_COUNT).find(|&p| idx.page_loc(p).map(|l| l.len > 0).unwrap_or(false)).unwrap_or(1);
                state.settings.third = 0;
            }
        }
        let mut app = App::new(state);
        app.cfg = LayoutConfig::x4_full();
        // Bezel insets: how many edge pixels this unit's case hides.
        app.cfg.inset_top = cfg.get_u32("inset_top", app.cfg.inset_top).min(60);
        app.cfg.inset_right = cfg.get_u32("inset_right", app.cfg.inset_right).min(60);
        app.cfg.inset_bottom = cfg.get_u32("inset_bottom", app.cfg.inset_bottom).min(60);
        app.cfg.inset_left = cfg.get_u32("inset_left", app.cfg.inset_left).min(60);
        app.caps = Caps {
            frontlight: caps & CAP_FRONTLIGHT != 0,
            reflow: caps & CAP_REFLOW != 0,
            sideways: true,
            wifi: caps & CAP_WIFI != 0,
            clock: caps & CAP_CLOCK != 0,
            stock_slot: caps & CAP_STOCK_SLOT != 0,
            buttons_only: caps & CAP_TOUCH == 0,
            // Only where the panel can show the grays it measures.
            gray_test: cfg.get_u32("gray_test", 0) == 1 && caps & CAP_GRAY != 0,
        };
        app.firmware = (midad_ota::VERSION, midad_ota::BUILD);
        app.wifi = read_whole(&format!("{BASE_DIR}/wifi.txt"), 4096)
            .and_then(|b| String::from_utf8(b).ok())
            .map(|t| quran_core::app::WifiConfig::from_text(&t))
            .unwrap_or_default();
        let pack_version = PackIndex::parse(&idx_bytes).map(|i| i.version()).unwrap_or(0);
        let cache_kib = cfg.get_u32("cache_kib", 3072);
        let pack_hash = fnv64(FNV_OFFSET, &idx_bytes);
        let cfg_hash = fnv64(FNV_OFFSET, cfg.text.as_bytes());
        Ok(Reader {
            idx_bytes,
            pages_len,
            fonts: FontStore::new(4),
            loader: SdLoader { paths },
            cache: GlyphCache::new(cache_kib as usize * 1024),
            app,
            canvas: Canvas::new(width, height),
            curve: ToneCurve { gamma: cfg.get_f32("gamma", 0.8), contrast: cfg.get_f32("contrast", 1.0) },
            bands: ToneBands::from_gray_start(cfg.get_u32("gray_start", 64).clamp(1, 252) as u8),
            method: if cfg.get_u32("diffuse", 1) == 0 { ToneMethod::Bands } else { ToneMethod::Diffuse },
            levels: GrayLevels::from_percent(cfg.get_u32("gray_light", 81), cfg.get_u32("gray_dark", 93)),
            threshold: cfg.get_u32("threshold", 110).min(255) as u8,
            gray: caps & CAP_GRAY != 0,
            width,
            height,
            frames: Vec::new(),
            fonts_for: None,
            failed: Vec::new(),
            cards,
            dirty: false,
            device: String::from(midad_ota::DEVICE_X4PRO),
            pack_version,
            manifest: None,
            hasher: None,
            pack_hash,
            cfg_hash,
            // double_tap_ms=0 in midad.cfg: taps act at once, no zooming by touch.
            taps: TapGate::new(cfg.get_u32("double_tap_ms", quran_core::gesture::DOUBLE_TAP_MS).min(1000)),
            record: None,
        })
    }

    fn key(app: &App) -> FrameKey {
        let s = &app.state.settings;
        FrameKey { page: app.page(), view: s.view, sideways: s.sideways as u8, third: s.third, onebit: s.onebit, frame: s.frame as u8, ink: s.ink as u8, zoom: app.zoom }
    }

    /// The shared fonts and the page's own font: what one frame needs.
    fn ensure_page_font(&mut self, p: u16) {
        for id in quran_pack::SHARED_FONTS {
            self.fonts.ensure(id, true, &mut self.loader);
        }
        self.fonts.ensure_page(p, &mut self.loader);
    }

    /// Keep the shared fonts, the page font and its neighbours resident
    /// (the prefetch's set; the first frame after a boot skips the
    /// neighbours so the page shows sooner).
    fn ensure_fonts(&mut self, p: u16) {
        self.ensure_page_font(p);
        if p < PAGE_COUNT {
            self.fonts.ensure_page(p + 1, &mut self.loader);
        }
        if p > 1 {
            self.fonts.ensure_page(p - 1, &mut self.loader);
        }
    }

    /// Coverage → panel planes for the current settings.
    fn finish(&mut self) -> Frame {
        // Bold's thicker glyphs came from the cache; the curve does the rest.
        let ink = self.app.state.settings.ink;
        let curve = self.curve.with_ink(ink);
        if self.app.raw_tones() && self.gray {
            Frame::Gray(raw_planes(&self.canvas))
        } else if self.app.state.settings.onebit || !self.gray {
            let lum = to_1bit(&self.canvas, &curve, self.threshold);
            let (width, height) = (self.canvas.width, self.canvas.height);
            Frame::Bw { width, height, bits: pack_1bpp(&lum, width, height) }
        } else {
            Frame::Gray(planes_by(&self.canvas, &curve, &self.bands, &self.levels, self.method))
        }
    }

    /// Page `page`'s record from the card. A missing or empty record is
    /// `None` ("no page"); a record that points outside pages.bin (a partial
    /// card copy) is an error, not a panic, so the firmware keeps the screen
    /// instead of restarting into the same page forever.
    fn read_record(&self, page: u16) -> Result<Option<Vec<u8>>, String> {
        let idx = PackIndex::parse(&self.idx_bytes).map_err(|e| format!("{e:?}"))?;
        let record = match idx.page_loc(page) {
            Ok(l) if l.len > 0 => {
                let start = l.offset as usize;
                start
                    .checked_add(l.len as usize)
                    .filter(|&end| end <= self.pages_len)
                    .ok_or_else(|| {
                        format!(
                            "page {} record at {}+{} lies outside pages.bin ({} bytes): incomplete pack on the card?",
                            page,
                            l.offset,
                            l.len,
                            self.pages_len
                        )
                    })?;
                Some(read_range(&format!("{PACK_DIR}/pages.bin"), start, l.len as usize).ok_or("pages.bin: read failed")?)
            }
            _ => None,
        };
        Ok(record)
    }

    /// The current page's record, read once per page (the magnifier's line
    /// steps need it for every event and every neighbour key).
    fn page_record(&mut self) -> Option<Vec<u8>> {
        let p = self.app.page();
        if self.record.as_ref().map(|(q, _)| *q) != Some(p) {
            let bytes = self.read_record(p).ok().flatten()?;
            self.record = Some((p, bytes));
        }
        self.record.as_ref().map(|(_, b)| b.clone())
    }

    fn render_app(&mut self, app: &App) -> Result<Frame, String> {
        let idx = PackIndex::parse(&self.idx_bytes).map_err(|e| format!("{e:?}"))?;
        // Only the reading screen draws the page; menus and lists read
        // nothing from pages.bin.
        let record = if app.screen == Screen::Reading { self.read_record(app.page())? } else { None };
        let page = record.as_deref().and_then(|b| PageData::parse(b).ok());
        let (w, h) = app.screen_size();
        shape_canvas(&mut self.canvas, w as usize, h as usize);
        let faces = self.fonts.faces();
        app.render(&idx, page.as_ref(), &faces, &mut self.canvas, &mut self.cache).map_err(|e| format!("{e:?}"))?;
        drop(faces);
        Ok(self.finish())
    }

    /// A touch event as the app sees it (see [`turn_touch`]).
    fn sideways_event(&self, ev: Event) -> Event {
        match self.app.sideways() {
            Some(left) => turn_touch(ev, left, self.width as i32, self.height as i32),
            None => ev,
        }
    }

    /// The frame for the current screen, using the prefetched one when it
    /// matches.
    fn frame(&mut self) -> Result<Rc<Frame>, String> {
        let reading = self.app.screen == Screen::Reading;
        let key = Self::key(&self.app);
        if reading {
            self.trim_frames();
            if let Some((_, f)) = self.frames.iter().find(|(k, _)| *k == key) {
                return Ok(Rc::clone(f));
            }
            self.ensure_page_font(self.app.page());
        } else {
            // Menus and lists draw with the shared fonts only.
            for id in quran_pack::SHARED_FONTS {
                self.fonts.ensure(id, true, &mut self.loader);
            }
        }
        let app = self.app.clone();
        let frame = Rc::new(self.render_app(&app)?);
        if reading {
            self.frames.push((key, Rc::clone(&frame)));
        }
        Ok(frame)
    }

    /// The current page's record while the magnifier (or `ev`, a double
    /// tap that may start it) needs it; `None` otherwise, so plain page
    /// turns read nothing extra from the card.
    fn zoom_record(&mut self, ev: Option<Event>) -> Option<Vec<u8>> {
        if self.app.zoom.is_some() || matches!(ev, Some(Event::DoubleTap { .. })) {
            self.page_record()
        } else {
            None
        }
    }

    /// The reader as it would be after `ev` from here, missing pages
    /// skipped the way `handle` skips them. `page` = the current page's
    /// record, for a magnified line's steps.
    fn turned(&self, ev: Event, page: Option<&PageData<'_>>) -> App {
        let mut tmp = self.app.clone();
        tmp.screen = Screen::Reading;
        let (before, third) = (tmp.page(), tmp.state.settings.third);
        let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
        tmp.handle_page(ev, &idx, page);
        let page = self.skipped(before, tmp.page());
        Self::land(&mut tmp, before, third, page);
        tmp
    }

    /// The frames a turn can need from here: this screen, the next, the
    /// previous (in a half-page view those differ in view, not only page).
    fn wanted_keys(&mut self) -> [FrameKey; 3] {
        let rec = self.zoom_record(None);
        let pd = rec.as_deref().and_then(|b| PageData::parse(b).ok());
        [Self::key(&self.app), Self::key(&self.turned(Event::Next, pd.as_ref())), Self::key(&self.turned(Event::Prev, pd.as_ref()))]
    }

    /// Drop every cached frame a turn from here cannot show.
    fn trim_frames(&mut self) {
        let keep = self.wanted_keys();
        self.frames.retain(|(k, _)| keep.contains(k));
        self.failed.retain(|k| keep.contains(k));
    }

    /// Render what a forward turn from the current position would show.
    /// Returns true when work was done.
    fn prefetch(&mut self) -> bool {
        if self.app.screen != Screen::Reading || PREFETCH_WAITERS.load(Ordering::Acquire) > 0 {
            return false;
        }
        self.trim_frames();
        let cur = Self::key(&self.app);
        let rec = self.zoom_record(None);
        let pd = rec.as_deref().and_then(|b| PageData::parse(b).ok());
        // The next page first (the likelier turn), then the previous one;
        // one page per call so the caller can interleave other work. (With
        // a line magnified: the next and previous lines.)
        for ev in [Event::Next, Event::Prev] {
            let tmp = self.turned(ev, pd.as_ref());
            let key = Self::key(&tmp);
            if key == cur || tmp.screen != Screen::Reading || self.frames.iter().any(|(k, _)| *k == key) || self.failed.contains(&key) {
                continue;
            }
            // The current page's neighbours are exactly the fonts the two
            // prefetches need; asking for the neighbour's neighbours would
            // evict them again (three resident page fonts). Loading them
            // (card reads, ~0.2 s a font) is a step of its own, so the
            // caller's lock is free between it and the render.
            let p = self.app.page();
            if self.fonts_for != Some(p) {
                self.ensure_fonts(p);
                self.fonts_for = Some(p);
                return true;
            }
            self.ensure_fonts(p); // resident by now: lookups only
            match self.render_app(&tmp) {
                Ok(frame) => {
                    self.frames.push((key, Rc::new(frame)));
                    return true;
                }
                Err(e) => {
                    // Remember the failure so the caller's "until nothing is
                    // left" loop ends instead of retrying this page forever.
                    log(&format!("prefetch error: {e}"));
                    self.failed.push(key);
                }
            }
        }
        false
    }

    fn save_state(&mut self) {
        let text = self.app.state.to_text();
        if !write_whole(&format!("{BASE_DIR}/state.txt"), text.as_bytes()) {
            log("could not save state");
        }
        if self.app.take_wifi_dirty() && !write_whole(&format!("{BASE_DIR}/wifi.txt"), self.app.wifi.to_text().as_bytes()) {
            log("could not save wifi.txt");
        }
        self.dirty = false;
    }

    fn has_page(&self, page: u16) -> bool {
        PackIndex::parse(&self.idx_bytes).ok().and_then(|i| i.page_loc(page).ok()).map(|l| l.len > 0).unwrap_or(false)
    }

    /// Partial packs: continue in the same direction to the nearest page present.
    fn skip_missing(&mut self, before: u16, third: u8) {
        let page = self.skipped(before, self.app.page());
        Self::land(&mut self.app, before, third, page);
    }

    /// Put `app` on `page` after a move from (`before`, `third`): when the
    /// move found no page to land on, it stays where it was, third included
    /// (a turn past the end of a partial pack resets the third on the way).
    fn land(app: &mut App, before: u16, third: u8, page: u16) {
        if page == before && app.page() != before {
            app.state.settings.third = third;
        }
        app.state.page = page;
    }

    /// Where a move from `before` to `now` lands once missing pages are skipped.
    fn skipped(&self, before: u16, now: u16) -> u16 {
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

    /// Apply an event. Returns `Some(full_refresh)` when the screen must be redrawn.
    fn handle(&mut self, ev: Event) -> Option<bool> {
        let (before, third) = (self.app.page(), self.app.state.settings.third);
        let from_menu = self.app.screen != Screen::Reading;
        let rec = self.zoom_record(Some(ev));
        let pd = rec.as_deref().and_then(|b| PageData::parse(b).ok());
        let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
        let ev = match (ev, &self.app.screen) {
            (Event::Tap { x, y }, Screen::GoToPage { .. }) => self.app.keypad_event(x, y).unwrap_or(ev),
            _ => ev,
        };
        let in_view = self.app.full_view();
        let action = self.app.handle_page(ev, &idx, pd.as_ref());
        self.skip_missing(before, third);
        let to_reading = from_menu && self.app.screen == Screen::Reading;
        // A full-screen view (the progress after a khatam's last page) comes
        // up clean, as the page does after a menu.
        let to_view = !in_view && self.app.full_view();
        match action {
            Action::None => None,
            Action::Redraw { full } => Some(full || to_reading || to_view),
            Action::Save => {
                self.dirty = true;
                self.save_state();
                Some(to_reading || to_view || (self.app.page() != before && self.app.turns_since_full == 0))
            }
        }
    }

    /// Draw one sleep card as a frame.
    fn card_frame(&mut self) -> Result<Frame, String> {
        let bytes = self.cards.as_ref().and_then(|c| c.next()).ok_or("no card")?;
        let card = Card::parse(&bytes).map_err(|e| format!("{e:?}"))?;
        for id in card.font_ids() {
            if !self.fonts.ensure(id, true, &mut self.loader) {
                return Err(format!("card font {id} missing"));
            }
        }
        // Cards are portrait whatever way the page is read.
        shape_canvas(&mut self.canvas, self.width, self.height);
        self.canvas.clear();
        let faces = self.fonts.faces();
        card.draw(&faces, &mut self.canvas, &mut self.cache);
        drop(faces);
        Ok(self.finish())
    }
}

/// A touch on a sideways screen. The firmware reports touches in portrait
/// coordinates (`w`×`h`): turned left, the portrait's top edge is the
/// screen's left edge and its right edge the top; turned right, the other
/// way. A swipe along the turned screen's long side arrives as a portrait
/// scroll, and a portrait swipe runs along its short side.
fn turn_touch(ev: Event, left: bool, w: i32, h: i32) -> Event {
    match ev {
        Event::Tap { x, y } => {
            let (x, y) = (x as i32, y as i32);
            let (sx, sy) = if left { (y, w - 1 - x) } else { (h - 1 - y, x) };
            Event::Tap { x: sx.clamp(0, h - 1) as u16, y: sy.clamp(0, w - 1) as u16 }
        }
        Event::Scroll { forward } => Event::Swipe { dx: if forward == left { -100 } else { 100 } },
        Event::Swipe { dx } => Event::Scroll { forward: (dx > 0) == left },
        other => other,
    }
}

/// Give `canvas` `w`×`h` pixels (portrait and sideways have the same count,
/// so this only swaps the dimensions).
fn shape_canvas(canvas: &mut Canvas, w: usize, h: usize) {
    if (canvas.width, canvas.height) != (w, h) {
        canvas.width = w;
        canvas.height = h;
        canvas.data.resize(w * h, 0);
    }
}

/// Copy a frame into the three panel buffers. Returns 1 when the frame is
/// B/W only (the gray buffers are untouched), else 0.
///
/// # Safety
/// Each non-null buffer must hold a full panel frame for `rot`.
unsafe fn emit(frame: &Frame, rot: Rotation, base: *mut u8, lsb: *mut u8, msb: *mut u8) -> i32 {
    let (w, h) = frame.size();
    let (pw, ph) = rot.panel_size(w, h);
    let n = stride(pw) * ph;
    let base = core::slice::from_raw_parts_mut(base, n);
    base.fill(0);
    match frame {
        Frame::Bw { bits, .. } => {
            rotate_set(bits, w, h, rot, base);
            1
        }
        Frame::Gray(p) => {
            rotate_set(&p.base, w, h, rot, base);
            if lsb.is_null() || msb.is_null() {
                return 1;
            }
            let lsb = core::slice::from_raw_parts_mut(lsb, n);
            let msb = core::slice::from_raw_parts_mut(msb, n);
            lsb.fill(0);
            msb.fill(0);
            rotate_set(&p.lsb, w, h, rot, lsb);
            rotate_set(&p.msb, w, h, rot, msb);
            if p.is_bw() {
                1
            } else {
                0
            }
        }
    }
}

// ------------------------------------------------------------------- C API

/// Event ids (see `firmware/include/midad.h`).
pub const EV_NEXT: i32 = 1;
pub const EV_PREV: i32 = 2;
pub const EV_MENU: i32 = 3;
pub const EV_UP: i32 = 4;
pub const EV_DOWN: i32 = 5;
pub const EV_SELECT: i32 = 6;
pub const EV_BACK: i32 = 7;
pub const EV_DIGIT: i32 = 8;
pub const EV_BOOKMARK: i32 = 9;
pub const EV_TAP: i32 = 10;
pub const EV_SWIPE: i32 = 11;
pub const EV_SCROLL: i32 = 12;

fn event_from(ev: i32, a: i32, b: i32) -> Option<Event> {
    Some(match ev {
        EV_NEXT => Event::Next,
        EV_PREV => Event::Prev,
        EV_MENU => Event::Menu,
        EV_UP => Event::Up,
        EV_DOWN => Event::Down,
        EV_SELECT => Event::Select,
        EV_BACK => Event::Back,
        EV_DIGIT => Event::Digit(a.clamp(0, 9) as u8),
        EV_BOOKMARK => Event::Bookmark,
        EV_TAP => Event::Tap { x: a.clamp(0, u16::MAX as i32) as u16, y: b.clamp(0, u16::MAX as i32) as u16 },
        EV_SWIPE => Event::Swipe { dx: a.clamp(i16::MIN as i32, i16::MAX as i32) as i16 },
        EV_SCROLL => Event::Scroll { forward: a != 0 },
        _ => return None,
    })
}

/// Open the reader from the card. `caps` is a bitmask of `CAP_*`. Returns
/// null on failure (`midad_error` says why).
#[no_mangle]
pub extern "C" fn midad_open(caps: u32) -> *mut Reader {
    match Reader::open(caps) {
        Ok(r) => Box::into_raw(Box::new(r)),
        Err(e) => {
            set_error(&e);
            core::ptr::null_mut()
        }
    }
}

/// # Safety
/// `r` must come from `midad_open` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn midad_close(r: *mut Reader) {
    if !r.is_null() {
        drop(Box::from_raw(r));
    }
}

/// Last error message (NUL-terminated, static).
#[no_mangle]
pub extern "C" fn midad_error() -> *const c_char {
    core::ptr::addr_of!(LAST_ERROR) as *const c_char
}

/// Bits returned by `midad_event`.
pub const RESULT_REDRAW: i32 = 1;
pub const RESULT_FULL: i32 = 2;
/// A tap is held for a possible double tap: call `midad_tick` until this
/// bit clears.
pub const RESULT_HELD: i32 = 4;

/// Feed one input event. Returns `RESULT_*` bits (0 = nothing to do).
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_event(r: *mut Reader, ev: i32, a: i32, b: i32) -> i32 {
    midad_event_at(r, ev, a, b, millis())
}

/// `midad_event` for input that happened at `at_ms` (the millisecond clock),
/// queued while the frontend was busy: double taps are told by these times.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_event_at(r: *mut Reader, ev: i32, a: i32, b: i32, at_ms: u32) -> i32 {
    let Some(reader) = r.as_mut() else { return 0 };
    let Some(ev) = event_from(ev, a, b) else { return 0 };
    let ev = reader.sideways_event(ev);
    // A tap on the page waits to see whether it is the first of a double
    // tap (the gate hands back what is due now, held taps first).
    let hold = reader.app.holds_taps();
    let mut out = 0;
    for ev in reader.taps.feed_at(ev, at_ms, millis(), hold).into_iter().flatten() {
        out |= result_bits(reader.handle(ev));
    }
    out | if reader.taps.pending() { RESULT_HELD } else { 0 }
}

fn result_bits(redraw: Option<bool>) -> i32 {
    match redraw {
        None => 0,
        Some(full) => RESULT_REDRAW | if full { RESULT_FULL } else { 0 },
    }
}

/// Deliver a tap held for a double tap once its wait is over. Call it while
/// the last result had `RESULT_HELD` set. Returns `RESULT_*` bits.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_tick(r: *mut Reader) -> i32 {
    let Some(reader) = r.as_mut() else { return 0 };
    let out = match reader.taps.poll(millis()) {
        Some(ev) => result_bits(reader.handle(ev)),
        None => 0,
    };
    out | if reader.taps.pending() { RESULT_HELD } else { 0 }
}

/// Render the current screen into panel buffers (packed 1 bpp, MSB first,
/// 1 = white in `base`; the gray masks use the overlay encoding). `rotation`
/// is 0 (as drawn, 480×800), 1 (90° CW → 800×480) or 2 (90° CCW).
/// Returns 0 with gray planes written, 1 when the frame is B/W only (gray
/// buffers untouched; `lsb`/`msb` may be null), or -1 on error.
///
/// # Safety
/// Buffers must hold a full frame for the rotation.
#[no_mangle]
pub unsafe extern "C" fn midad_render(r: *mut Reader, base: *mut u8, lsb: *mut u8, msb: *mut u8, rotation: i32) -> i32 {
    let Some(reader) = r.as_mut() else { return -1 };
    if base.is_null() {
        return -1;
    }
    let t = millis();
    let key = Reader::key(&reader.app);
    let hit = reader.app.screen == Screen::Reading && reader.frames.iter().any(|(k, _)| *k == key);
    match reader.frame() {
        Ok(frame) => {
            let t_render = millis().wrapping_sub(t);
            // A sideways screen goes onto the panel a quarter turn round.
            let rot = match reader.app.sideways() {
                Some(left) => Rotation::from_code(rotation).turned(left),
                None => Rotation::from_code(rotation),
            };
            let kind = emit(&frame, rot, base, lsb, msb);
            log(&format!(
                "page {} {:?} render {t_render} ms{} rotate {} ms {}",
                reader.app.page(),
                reader.app.state.settings.view,
                if hit { " (prefetched)" } else { "" },
                millis().wrapping_sub(t).saturating_sub(t_render),
                if kind == 1 { "bw" } else { "gray" }
            ));
            kind
        }
        Err(e) => {
            set_error(&format!("render: {e}"));
            -1
        }
    }
}

/// How many foreground callers wait for the reader lock the prefetch
/// holds (counted, without the lock): while any do, the prefetch stops
/// after its current step. Only the waiters themselves take it back down,
/// so nothing else can clear a pause that is still wanted.
static PREFETCH_WAITERS: AtomicU32 = AtomicU32::new(0);

/// 1 = a caller starts waiting for the lock (the prefetch stops after the
/// step it is on); 0 = that caller has the lock now. Calls pair up. Safe
/// to call without the reader lock.
#[no_mangle]
pub extern "C" fn midad_prefetch_pause(on: i32) {
    if on != 0 {
        PREFETCH_WAITERS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = PREFETCH_WAITERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
    }
}

/// Idle work: render the next page into the prefetch slot. Returns 1 when
/// something was done (call again later), 0 when there is nothing to do.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_prefetch(r: *mut Reader) -> i32 {
    let Some(reader) = r.as_mut() else { return 0 };
    let t = millis();
    if reader.prefetch() {
        log(&format!("prefetch {} ms (cache {} glyphs, {} KiB)", millis().wrapping_sub(t), reader.cache.len(), reader.cache.used_bytes() / 1024));
        1
    } else {
        0
    }
}

/// Render the next sleep card like `midad_render`; -1 when there are none.
///
/// # Safety
/// As `midad_render`.
#[no_mangle]
pub unsafe extern "C" fn midad_sleep_card(r: *mut Reader, base: *mut u8, lsb: *mut u8, msb: *mut u8, rotation: i32) -> i32 {
    let Some(reader) = r.as_mut() else { return -1 };
    if base.is_null() || reader.cards.is_none() {
        return -1;
    }
    reader.frames.clear();
    reader.fonts_for = None; // card fonts may push the page fonts out
    match reader.card_frame() {
        Ok(frame) => emit(&frame, Rotation::from_code(rotation), base, lsb, msb),
        Err(e) => {
            log(&format!("sleep card: {e}"));
            -1
        }
    }
}

/// Drop the prefetched frame (after the panel showed something else).
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_invalidate(r: *mut Reader) {
    if let Some(reader) = r.as_mut() {
        reader.frames.clear();
    }
}

/// Write the state file if it changed since the last save.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_save(r: *mut Reader) {
    if let Some(reader) = r.as_mut() {
        if reader.dirty {
            reader.save_state();
        }
    }
}

/// A fingerprint of everything the reading page depends on: the page and
/// its view, the look settings, the bookmark ribbon, the pack, midad.cfg
/// and this build. A frame the platform kept under the same key (across a
/// sleep or a restart) is the frame `midad_render` would draw now, so it
/// can go on the panel before anything is rendered. 0 off the page.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_wake_key(r: *mut Reader) -> u64 {
    let Some(reader) = r.as_ref() else { return 0 };
    if reader.app.screen != Screen::Reading {
        return 0;
    }
    let k = Reader::key(&reader.app);
    let s = &reader.app.state.settings;
    let mut h = fnv64(FNV_OFFSET, &k.page.to_le_bytes());
    let zoom = k.zoom.map(|z| [1, z.line, z.forward as u8]).unwrap_or([0; 3]);
    let looks = [k.view as u8, k.sideways, k.third, k.onebit as u8, k.frame, k.ink, s.mode as u8, s.reflow_em_px, reader.app.is_bookmarked() as u8, reader.gray as u8, zoom[0], zoom[1], zoom[2]];
    h = fnv64(h, &looks);
    h = fnv64(h, &(reader.pages_len as u64).to_le_bytes());
    h = fnv64(h, &reader.pack_hash.to_le_bytes());
    h = fnv64(h, &reader.cfg_hash.to_le_bytes());
    h = fnv64(h, midad_ota::VERSION.as_bytes());
    h = fnv64(h, &midad_ota::BUILD.to_le_bytes());
    h.max(1)
}

/// 1 while the page is on screen (not a menu or list).
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_is_reading(r: *mut Reader) -> i32 {
    r.as_ref().map(|r| (r.app.screen == Screen::Reading) as i32).unwrap_or(0)
}

/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_page(r: *mut Reader) -> u16 {
    r.as_ref().map(|r| r.app.page()).unwrap_or(0)
}

/// Settings the firmware acts on.
pub const GET_BRIGHTNESS: i32 = 0;
pub const GET_WARMTH: i32 = 1;
pub const GET_ONEBIT: i32 = 2;
pub const GET_FULL_EVERY: i32 = 3;
pub const GET_SLEEP_CLOCK: i32 = 4;
pub const GET_SLEEP_PROGRESS: i32 = 5;

/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_get(r: *mut Reader, key: i32) -> i32 {
    let Some(reader) = r.as_ref() else { return -1 };
    let s = &reader.app.state.settings;
    match key {
        GET_BRIGHTNESS => s.brightness as i32,
        GET_WARMTH => s.warmth as i32,
        GET_ONEBIT => s.onebit as i32,
        GET_FULL_EVERY => s.full_refresh_every as i32,
        // The clock is the chosen sleep screen (whether or not the time is set).
        GET_SLEEP_CLOCK => (s.sleep_screen == quran_core::app::SleepScreen::Clock && reader.app.caps.clock) as i32,
        // The progress is the chosen sleep screen (it gains its dates once
        // the clock is set).
        GET_SLEEP_PROGRESS => reader.app.sleep_progress() as i32,
        _ => -1,
    }
}

/// Integer config value from `/midad/midad.cfg` for the firmware's own keys.
///
/// # Safety
/// `key` must be a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn midad_cfg_int(key: *const c_char, default: i32) -> i32 {
    let Ok(key) = CStr::from_ptr(key).to_str() else { return default };
    Config::load().get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// String config value from `/midad/midad.cfg` (or `def`) into `out`,
/// NUL-terminated and truncated to `cap`. Returns 1 when the key is set.
///
/// # Safety
/// `key` and `def` NUL-terminated (or `def` null); `out` holds `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn midad_cfg_str(key: *const c_char, def: *const c_char, out: *mut u8, cap: usize) -> i32 {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let def = if def.is_null() { "" } else { CStr::from_ptr(def).to_str().unwrap_or("") };
    let Ok(key) = CStr::from_ptr(key).to_str() else { return 0 };
    let cfg = Config::load();
    let (v, found) = match cfg.get(key) {
        Some(v) => (v, true),
        None => (def, false),
    };
    let n = v.len().min(cap - 1);
    core::ptr::copy_nonoverlapping(v.as_ptr(), out, n);
    *out.add(n) = 0;
    found as i32
}

/// Draw up to three lines of text (NUL-terminated, null = empty) centred on
/// a white 480×800 frame, rotated like `midad_render`, into `base`
/// (packed 1 bpp, 1 = white). For messages the firmware shows on its own
/// (USB prompt, errors) without a reader instance.
///
/// # Safety
/// `base` must hold a full frame for the rotation.
#[no_mangle]
pub unsafe extern "C" fn midad_message(base: *mut u8, rotation: i32, l1: *const c_char, l2: *const c_char, l3: *const c_char) {
    if base.is_null() {
        return;
    }
    let (w, h) = (480usize, 800usize);
    let mut canvas = Canvas::new(w, h);
    let cfg = Config::load();
    let (it, ir, ib, il) = (
        cfg.get_u32("inset_top", 10).min(60) as i32,
        cfg.get_u32("inset_right", 8).min(60) as i32,
        cfg.get_u32("inset_bottom", 4).min(60) as i32,
        cfg.get_u32("inset_left", 8).min(60) as i32,
    );
    let text = |p: *const c_char| if p.is_null() { None } else { Some(CStr::from_ptr(p).to_str().unwrap_or("?")) };
    let (title, body) = (text(l1).unwrap_or(""), [text(l2), text(l3)]);
    // A card inside the visible area: title, rule, then the body lines
    // word-wrapped at a smaller size, the whole block centred vertically.
    let (cx0, cy0) = (il + 24, it + 24);
    let (cw, ch) = (w as i32 - il - ir - 48, h as i32 - it - ib - 48);
    let pad = 28;
    let (tz, bz) = (3u32, 2u32);
    let (tlh, blh) = (7 * tz as i32 + 10, 7 * bz as i32 + 8);
    let mut lines: Vec<String> = Vec::new();
    for b in body.into_iter().flatten() {
        let mut line = String::new();
        for word in b.split(' ').filter(|w| !w.is_empty()) {
            let cand = if line.is_empty() { String::from(word) } else { format!("{line} {word}") };
            if uifont::text_width(&cand, bz) as i32 <= cw - 2 * pad || line.is_empty() {
                line = cand;
            } else {
                lines.push(core::mem::take(&mut line));
                line = String::from(word);
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
        lines.push(String::new()); // a blank line between the two body texts
    }
    while lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    let block_h = tlh + 14 + lines.len() as i32 * blh;
    let mut y = cy0 + (ch - block_h) / 2;
    canvas.stroke_rounded_rect(cx0, cy0, cw, ch, 12, 2, 255);
    canvas.stroke_rounded_rect(cx0 + 6, cy0 + 6, cw - 12, ch - 12, 8, 1, 255);
    uifont::draw_text_centered(&mut canvas, title, w as i32 / 2, y, tz, 255);
    y += tlh;
    let rule_w = (uifont::text_width(title, tz) as i32 + 40).min(cw - 2 * pad);
    canvas.fill_rect(w as i32 / 2 - rule_w / 2, y, rule_w, 2, 255);
    y += 14;
    for l in &lines {
        uifont::draw_text_centered(&mut canvas, l, w as i32 / 2, y, bz, 255);
        y += blh;
    }
    let lum = to_1bit(&canvas, &ToneCurve::default(), 128);
    let bits = pack_1bpp(&lum, w, h);
    let rot = Rotation::from_code(rotation);
    let (pw, ph) = rot.panel_size(w, h);
    let out = core::slice::from_raw_parts_mut(base, stride(pw) * ph);
    out.fill(0);
    rotate_set(&bits, w, h, rot, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_with_nowhere_to_land_keeps_its_third() {
        let mut app = App::new(Persisted::default());
        // Turned past the end of a partial pack: page 11 is missing and the
        // turn reset the third on the way; the search found nothing.
        app.state.page = 11;
        app.state.settings.third = 0;
        Reader::land(&mut app, 10, 2, 10);
        assert_eq!((app.page(), app.state.settings.third), (10, 2));
        // A turn that lands elsewhere keeps the third the turn chose.
        app.state.page = 11;
        app.state.settings.third = 0;
        Reader::land(&mut app, 10, 2, 12);
        assert_eq!((app.page(), app.state.settings.third), (12, 0));
    }

    #[test]
    fn sideways_touches_turn_with_the_screen() {
        let (w, h) = (480, 800);
        // Turned left: the portrait's top-right corner is the top-left one.
        assert_eq!(turn_touch(Event::Tap { x: 479, y: 0 }, true, w, h), Event::Tap { x: 0, y: 0 });
        assert_eq!(turn_touch(Event::Tap { x: 0, y: 799 }, true, w, h), Event::Tap { x: 799, y: 479 });
        // Turned right: the portrait's bottom-left corner is the top-left one.
        assert_eq!(turn_touch(Event::Tap { x: 0, y: 799 }, false, w, h), Event::Tap { x: 0, y: 0 });
        assert_eq!(turn_touch(Event::Tap { x: 479, y: 0 }, false, w, h), Event::Tap { x: 799, y: 479 });
        // Turned left, a finger moving up the portrait screen moves left on
        // the turned one; turned right, right.
        assert_eq!(turn_touch(Event::Scroll { forward: true }, true, w, h), Event::Swipe { dx: -100 });
        assert_eq!(turn_touch(Event::Scroll { forward: true }, false, w, h), Event::Swipe { dx: 100 });
        // A portrait swipe to the right is upwards turned left (forward).
        assert_eq!(turn_touch(Event::Swipe { dx: 50 }, true, w, h), Event::Scroll { forward: true });
        assert_eq!(turn_touch(Event::Swipe { dx: 50 }, false, w, h), Event::Scroll { forward: false });
        assert_eq!(turn_touch(Event::Next, true, w, h), Event::Next);
    }

    fn pack_present() -> bool {
        host::set_base(&std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../out/pack/pack.idx").exists()
    }

    #[test]
    fn events_map() {
        assert_eq!(event_from(EV_TAP, 10, 20), Some(Event::Tap { x: 10, y: 20 }));
        assert_eq!(event_from(EV_SWIPE, -100, 0), Some(Event::Swipe { dx: -100 }));
        assert_eq!(event_from(EV_DIGIT, 7, 0), Some(Event::Digit(7)));
        assert_eq!(event_from(99, 0, 0), None);
    }

    /// `MIDAD_MESSAGE_PBM=/path cargo test -p quran-x4 message_preview -- --ignored`
    /// writes the USB prompt as a PBM to look at on the host.
    #[test]
    #[ignore]
    fn message_preview() {
        let Ok(path) = std::env::var("MIDAD_MESSAGE_PBM") else { return };
        let mut buf = vec![0u8; stride(480) * 800];
        let l1 = CString::new("USB CABLE").unwrap();
        let l2 = CString::new("Tap the top half (or Confirm) to open the card on the computer.").unwrap();
        let l3 = CString::new("Tap the bottom half to keep reading. Connects by itself in 20 s.").unwrap();
        unsafe { midad_message(buf.as_mut_ptr(), 0, l1.as_ptr(), l2.as_ptr(), l3.as_ptr()) };
        // PBM: 1 = black, so the panel's 1 = white is inverted.
        let mut out = format!("P4\n480 800\n").into_bytes();
        out.extend(buf.iter().map(|b| !b));
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn message_frame_has_ink() {
        let mut buf = vec![0u8; 100 * 480];
        let l1 = CString::new("USB DRIVE?").unwrap();
        unsafe { midad_message(buf.as_mut_ptr(), 1, l1.as_ptr(), core::ptr::null(), core::ptr::null()) };
        let white: u32 = buf.iter().map(|b| b.count_ones()).sum();
        assert!(white > 100 * 480 * 8 * 9 / 10, "mostly white");
        assert!(white < 100 * 480 * 8, "some ink");
    }

    #[test]
    fn reader_renders_and_turns() {
        if !pack_present() {
            eprintln!("out/pack missing: skipping");
            return;
        }
        // Start from the first page every run: the saved page of an earlier
        // run can be the last one in the small test pack.
        let _ = std::fs::remove_file(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/midad_host/state.txt"));
        let r = midad_open(CAP_FRONTLIGHT | CAP_GRAY);
        assert!(!r.is_null(), "{}", unsafe { CStr::from_ptr(midad_error()).to_string_lossy() });
        let n = 100 * 480;
        let (mut base, mut lsb, mut msb) = (vec![0u8; n], vec![0u8; n], vec![0u8; n]);
        unsafe {
            let kind = midad_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1);
            assert_eq!(kind, 0, "a page has gray pixels");
            assert!(msb.iter().any(|&b| b != 0));
            let page = midad_page(r);
            assert_eq!(midad_prefetch(r), 1);
            assert_eq!(midad_event(r, EV_NEXT, 0, 0) & RESULT_REDRAW, RESULT_REDRAW);
            assert_eq!(midad_page(r), page + 1);
            assert!(midad_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            // Menu, then back.
            assert_ne!(midad_event(r, EV_MENU, 0, 0), 0);
            assert_eq!(midad_is_reading(r), 0);
            assert!(midad_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            assert_eq!(midad_event(r, EV_BACK, 0, 0), RESULT_REDRAW | RESULT_FULL);
            // Half-page view: the neighbours differ in view, not only page;
            // the prefetch must still settle (the neighbour fonts as a step
            // of their own, two renders, then nothing).
            (*r).app.state.settings.view = View::TopHalf;
            (*r).frames.clear();
            assert!(midad_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            let mut rounds = 0;
            while midad_prefetch(r) == 1 {
                rounds += 1;
                assert!(rounds <= 3, "prefetch does not settle in the half-page view");
            }
            assert_eq!((rounds, (*r).frames.len()), (3, 3));
            // Paused (input waiting for the lock): nothing until every
            // waiter has the lock.
            (*r).frames.clear();
            midad_prefetch_pause(1);
            midad_prefetch_pause(1);
            assert_eq!(midad_prefetch(r), 0);
            midad_prefetch_pause(0);
            assert_eq!(midad_prefetch(r), 0, "one waiter left");
            midad_prefetch_pause(0);
            assert_eq!(midad_prefetch(r), 1);
            // A frame rendered with another ink weight is not reused.
            let before = (*r).frames.len();
            (*r).app.state.settings.ink = quran_core::output::Ink::Bold;
            assert!(midad_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            assert!((*r).frames.len() <= before + 1);
            assert!((*r).frames.iter().all(|(k, _)| k.ink == quran_core::output::Ink::Bold as u8 || k.page != (*r).app.page() || k.view != View::TopHalf));
            midad_close(r);
        }
    }
}
