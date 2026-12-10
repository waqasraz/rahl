//! Xteink X4 family frontend of the Quran reader, as a C library.
//!
//! The firmware (`firmware/`, C++ on the FreeInk SDK) owns the hardware:
//! panel, buttons, touch, SD card, front light, sleep. Everything about
//! *what* is shown lives here: the reader state machine (`quran_core::app`),
//! font residency, the glyph cache, the next-page prefetch, the sleep card
//! and the persisted state. The two sides meet at a small C ABI:
//!
//! - exported (`rahl_*`, see `firmware/include/rahl.h`): open the reader,
//!   feed it an event, render the current screen as panel planes, prefetch,
//!   render a sleep card, save state;
//! - imported (`x4_*`, implemented in `firmware/src/shim.cpp`): memory,
//!   file reads/writes on the card, logging, the millisecond clock, panic.
//!
//! Paths are fixed on the card: `/quran/` holds the render pack (as built by
//! `quran-build`), `/rahl/` the state, config and log. Config keys read
//! here (`/rahl/rahl.cfg`, `key=value`, all optional):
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
//! `/rahl/wifi.txt` holds the Wi-Fi network (`ssid=`, `password=`), written
//! by the Wi-Fi screen or by hand; see `online` for the network C ABI.
//!
//! On the host (`--features std`, the default) the `x4_*` calls are backed by
//! `std::fs` under `out/pack` and `target/rahl_host` so the whole pipeline,
//! rotation included, runs in `cargo test`.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

mod lowmem;
pub mod online;
pub mod rotate;

#[cfg(feature = "std")]
#[doc(hidden)]
pub mod host;

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::ffi::CString;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, CStr};
use core::sync::atomic::{AtomicU32, Ordering};

use quran_core::app::{Action, App, Caps, Event, FrameKey, PageRender, Persisted, Screen};
use quran_core::fontstore::FontLoader;
#[cfg(not(feature = "lowmem"))]
use quran_core::fontstore::FontStore;
use quran_core::hadith::{Card, Cards};
use quran_core::output::{finish_lut, pack_1bpp, pack_lut_rows, raw_planes, to_1bit, GrayLevels, Planes, PlanesJob, ToneBands, ToneCurve, ToneMethod};
use quran_core::{uifont, Canvas, GlyphCache, LayoutConfig, TapGate};
use quran_pack::{PackIndex, PageData, PAGE_COUNT};

use rotate::{rotate_set, stride, Rotation};

// ---------------------------------------------------------------- platform

extern "C" {
    /// Allocate `size` bytes aligned to `align` (PSRAM preferred); null on failure.
    pub fn x4_alloc(size: usize, align: usize) -> *mut u8;
    pub fn x4_free(ptr: *mut u8);
    /// Size of a file on the card; -1 if there is no such file, -2 if it
    /// is there (or may be) but cannot be opened or measured.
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

/// `x4_file_size` for a file that is not on the card.
const FILE_MISSING: i64 = -1;

/// The state file is there but gave no state: run on defaults without
/// saving over it. Only a probe that found no file is a first run; a probe
/// that failed (`probe` -2) may hide a file that is there.
fn state_unreadable(probe: i64, loaded: bool) -> bool {
    probe != FILE_MISSING && !loaded
}

/// The state file: what the size probe said (see [`state_unreadable`])
/// and the state, when it read.
fn read_state() -> (i64, Option<Persisted>) {
    let state_path = format!("{BASE_DIR}/state.txt");
    // Memorize keeps a line per part (up to 24 words to watch each):
    // a whole Quran's worth is ~150-200 KB. Too small a cap here reads
    // as no state, and the next save would write the defaults over it.
    // A file that is there but does not read is not a first run.
    let probe = {
        let p = cpath(&state_path);
        unsafe { x4_file_size(p.as_ptr()) }
    };
    let loaded = read_whole(&state_path, 512 * 1024).and_then(|b| String::from_utf8(b).ok()).map(|t| Persisted::from_text(&t));
    (probe, loaded)
}

/// Fit a loaded state to the pack: a page the pack lacks opens on its first.
fn on_pack(state: &mut Persisted, idx: &PackIndex<'_>) {
    if idx.page_loc(state.page).map(|l| l.len == 0).unwrap_or(true) {
        state.page = (1..=PAGE_COUNT).find(|&p| idx.page_loc(p).map(|l| l.len > 0).unwrap_or(false)).unwrap_or(1);
        state.settings.third = 0;
    }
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
const BASE_DIR: &str = "/rahl";

struct Config {
    text: String,
}

impl Config {
    fn load() -> Config {
        let text = read_whole(&format!("{BASE_DIR}/rahl.cfg"), 64 * 1024)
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

/// Where fonts are kept: whole, or (the original X4) read from the card a
/// glyph at a time.
#[cfg(not(feature = "lowmem"))]
type Fonts = FontStore;
#[cfg(feature = "lowmem")]
type Fonts = lowmem::CardFonts;

/// Page fonts kept: the current page's, its neighbours' and a companion
/// (none kept ahead where nothing is prefetched).
#[cfg(not(feature = "lowmem"))]
const PAGE_FONTS: usize = 4;
#[cfg(feature = "lowmem")]
const PAGE_FONTS: usize = 2;

/// Default glyph cache, KiB (`cache_kib`).
#[cfg(not(feature = "lowmem"))]
const CACHE_KIB: u32 = 3072;
#[cfg(feature = "lowmem")]
const CACHE_KIB: u32 = 32;

/// The rasterizer's largest buffer on the original X4: bigger glyphs are
/// rasterized a band of rows at a time.
#[cfg(feature = "lowmem")]
const RASTER_LIMIT: usize = 16 * 1024;

struct SdLoader {
    /// font id → path relative to the pack directory.
    #[cfg(not(feature = "lowmem"))]
    paths: Vec<(u16, String)>,
    /// The original X4 looks a path up in pack.idx when a font opens: a
    /// list of 611 paths would take 47 KB.
    #[cfg(feature = "lowmem")]
    idx: Rc<Vec<u8>>,
}

impl SdLoader {
    /// The pack has a font with this id.
    fn has(&self, font_id: u16) -> bool {
        self.path(font_id).is_some()
    }

    /// Font `font_id`'s path in the pack directory.
    fn path(&self, font_id: u16) -> Option<String> {
        #[cfg(not(feature = "lowmem"))]
        return self.paths.iter().find(|(id, _)| *id == font_id).map(|(_, p)| p.clone());
        #[cfg(feature = "lowmem")]
        return PackIndex::parse_with_ayahs(&self.idx, &lowmem::NoAyahs).ok()?.font_by_id(font_id).map(|f| f.path);
    }
}

/// The pack index over `bytes`, its ayah table in them or (the original
/// X4) on the card.
pub(crate) fn pack_index<'a>(bytes: &'a [u8], ayahs: &'a lowmem::CardAyahs) -> Result<PackIndex<'a>, quran_pack::PackError> {
    if ayahs.in_use() {
        PackIndex::parse_with_ayahs(bytes, ayahs)
    } else {
        PackIndex::parse(bytes)
    }
}

/// `pack.idx`: all of it, or (the original X4) all but the ayah table,
/// which stays on the card when it comes last.
fn read_pack_index() -> Result<(Vec<u8>, lowmem::CardAyahs), String> {
    let path = format!("{PACK_DIR}/pack.idx");
    if cfg!(feature = "lowmem") {
        let head = read_range(&path, 0, 64).ok_or("NO PACK: quran/pack.idx")?;
        if let Some(off) = PackIndex::ayahs_last(&head) {
            let bytes = read_range(&path, 0, off).ok_or("NO PACK: quran/pack.idx")?;
            let ayahs = lowmem::CardAyahs::on_card(&path, off as u32).ok_or("pack.idx path")?;
            return Ok((bytes, ayahs));
        }
    }
    Ok((read_whole(&path, 4 << 20).ok_or("NO PACK: quran/pack.idx")?, lowmem::CardAyahs::none()))
}

impl FontLoader for SdLoader {
    fn load(&mut self, font_id: u16) -> Option<Vec<u8>> {
        let path = self.path(font_id)?;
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
#[derive(Clone, PartialEq, Debug)]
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

/// The fonts drawing page `p` needs, with whether each stays for good: the
/// shared ones, the page's own and its companion (when the pack has one).
fn page_fonts(p: u16) -> impl Iterator<Item = (u16, bool)> {
    quran_pack::SHARED_FONTS.into_iter().map(|id| (id, true)).chain([(p, false), (quran_pack::companion_font_id(p), false)])
}

/// Coverage → a panel frame, a band of rows at a time.
enum Convert {
    Gray(PlanesJob),
    /// 1 bpp through a coverage → luminance table; `row` = rows done.
    Bw { lum: [u8; 256], bits: Vec<u8>, row: usize },
}

impl Convert {
    /// Convert the next `rows` rows of `canvas` (the same canvas each
    /// call). True once every row is done.
    fn rows(&mut self, canvas: &Canvas, rows: usize) -> bool {
        match self {
            Convert::Gray(job) => job.rows(canvas, rows),
            Convert::Bw { lum, bits, row } => {
                let end = (*row + rows).min(canvas.height);
                pack_lut_rows(canvas, lum, bits, *row..end);
                *row = end;
                end >= canvas.height
            }
        }
    }

    fn into_frame(self, width: usize, height: usize) -> Frame {
        match self {
            Convert::Gray(job) => Frame::Gray(job.into_planes()),
            Convert::Bw { bits, .. } => Frame::Bw { width, height, bits },
        }
    }
}

/// A neighbour's frame the prefetch is making, a slice at a time: the
/// screen drawn a few glyphs at a time, then converted a band of rows at a
/// time. Its canvas is its own, so the foreground can draw in between.
struct Job {
    key: FrameKey,
    stage: Stage,
    /// When it began, the time spent on it and in how many slices (for the
    /// log).
    began: u32,
    busy: u32,
    slices: u32,
}

// One job at a time: its size does not matter.
#[allow(clippy::large_enum_variant)]
enum Stage {
    Draw(PageRender),
    Convert { canvas: Canvas, to: Convert },
}

impl Job {
    fn into_canvas(self) -> Canvas {
        match self.stage {
            Stage::Draw(r) => r.into_canvas(),
            Stage::Convert { canvas, .. } => canvas,
        }
    }
}

/// Longest the prefetch holds the reader in one call (a slice), so the
/// lock is free every so often even when nobody announced a wait; a caller
/// that waits (`rahl_prefetch_pause`) ends a slice after the glyph or
/// band of rows it is on.
const SLICE_MS: u32 = 30;
/// Rows a conversion does between checks for a reason to stop.
const BAND_ROWS: usize = 16;

/// Capability bits passed to `rahl_open`.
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
    idx_bytes: Rc<Vec<u8>>,
    /// The ayah table, when it is not in `idx_bytes` (the original X4).
    ayahs: lowmem::CardAyahs,
    /// Size of `quran/pages.bin`; page records are read from it on demand
    /// (a few KB each) rather than holding 1.6 MB that a boot has to wait for.
    pages_len: usize,
    fonts: Fonts,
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
    /// The neighbour frame the prefetch is making, a slice at a time.
    job: Option<Job>,
    /// A finished job's canvas, for the next one.
    spare: Option<Canvas>,
    /// The page whose neighbour fonts the prefetch is loading (one a
    /// slice), and the fonts it has tried for it.
    fonts_for: Option<u16>,
    fonts_tried: Vec<u16>,
    /// The longest a prefetch slice runs (`SLICE_MS`; 0 in tests: one
    /// step a call).
    slice_ms: u32,
    cards: Option<SleepCards>,
    dirty: bool,
    /// `state.txt` is on the card but could not be read (too big, an I/O
    /// error, not UTF-8): the reader runs on defaults and never saves over
    /// it, so the progress in it is not lost.
    state_unreadable: bool,
    /// Update channel identity: this device's id and the pack it reads.
    device: String,
    pack_version: u16,
    /// The newer release the last check verified.
    manifest: Option<rahl_ota::Manifest>,
    /// SHA-256 and byte count of an install download in progress.
    hasher: Option<(rahl_ota::Hasher, u64)>,
    /// Fingerprints of pack.idx and rahl.cfg, for `rahl_wake_key`.
    pack_hash: u64,
    cfg_hash: u64,
    /// Taps on the page wait for a possible second one (double tap).
    taps: TapGate,
    /// The last page record read, for the magnifier's line steps.
    record: Option<(u16, Vec<u8>)>,
    /// When the animating screen's next frame is due (`millis`), once the
    /// panel has shown the last one (see [`Reader::anim_poll`]).
    anim_due: Option<u32>,
    /// The page record of the screen being drawn in strips, from its base
    /// pass until its gray strips are done (see [`Reader::render_base_strips`]).
    strip_record: Option<Vec<u8>>,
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

/// The glyph cache's (hits, misses) so far (host only, for the tools).
#[cfg(feature = "std")]
#[doc(hidden)]
pub unsafe fn rahl_cache_stats(r: *const Reader) -> (u64, u64) {
    ((*r).cache.hits, (*r).cache.misses)
}

/// What a reader holds, by part, in bytes (host only: `examples/mem_budget.rs`
/// measures what the original X4's 400 KB would have to fit).
#[cfg(feature = "std")]
#[doc(hidden)]
pub unsafe fn rahl_mem_report(r: *const Reader) -> Vec<(&'static str, usize)> {
    let r = &*r;
    let planes = |f: &Frame| match f {
        Frame::Gray(p) => p.base.len() + p.lsb.len() + p.msb.len(),
        Frame::Bw { bits, .. } => bits.len(),
    };
    let (shared, page) = r.fonts.resident_bytes();
    let job = match &r.job {
        Some(Job { stage: Stage::Convert { canvas, .. }, .. }) => canvas.data.len(),
        Some(Job { stage: Stage::Draw(_), .. }) => r.width * r.height,
        None => 0,
    };
    vec![
        ("pack.idx", r.idx_bytes.len()),
        ("shared fonts", shared),
        ("page fonts", page),
        ("glyph cache", r.cache.used_bytes()),
        ("canvas", r.canvas.data.len()),
        ("spare canvas", r.spare.as_ref().map_or(0, |c| c.data.len())),
        ("prefetch job canvas", job),
        ("cached frames", r.frames.iter().map(|(_, f)| planes(f)).sum()),
        ("page record", r.record.as_ref().map_or(0, |(_, b)| b.len())),
        ("sleep card index", r.cards.as_ref().map_or(0, |c| c.prefix.len())),
    ]
}

impl Reader {
    /// Open the reader for a firmware with `caps`: the config, the pack and
    /// its fonts, the state and the sleep cards; the app set up for the X4.
    fn open(caps: u32) -> Result<Reader, String> {
        let cfg = Config::load();
        let (width, height) = (480usize, 800usize);
        let t = millis();
        let (idx_bytes, ayahs) = read_pack_index()?;
        let idx_bytes = Rc::new(idx_bytes);
        let pages_len = file_size(&format!("{PACK_DIR}/pages.bin")).ok_or("NO PAGES: quran/pages.bin")?;
        let font_count = match pack_index(&idx_bytes, &ayahs) {
            Ok(idx) => idx.font_count(),
            Err(e) => return Err(format!("BAD PACK: {e:?}")),
        };
        #[cfg(not(feature = "lowmem"))]
        let mut paths: Vec<(u16, String)> = pack_index(&idx_bytes, &ayahs).map(|idx| idx.fonts().map(|f| (f.id, f.path)).collect()).unwrap_or_default();
        log(&format!("pack read: idx {} KiB, pages.bin {} KiB, {} fonts, {} ms", idx_bytes.len() / 1024, pages_len / 1024, font_count, millis().wrapping_sub(t)));
        // The original X4 has no sleep cards yet: a card is drawn whole.
        #[cfg(not(feature = "lowmem"))]
        let cards = if cfg.get_u32("sleep_card", 1) == 1 {
            SleepCards::open(width, height).map(|(c, fonts)| {
                paths.extend(fonts);
                c
            })
        } else {
            None
        };
        #[cfg(feature = "lowmem")]
        let cards = None;
        let (probe, loaded) = read_state();
        let state_unreadable = state_unreadable(probe, loaded.is_some());
        if state_unreadable {
            log("state.txt could not be read: running on defaults, and not saving over it");
        }
        let mut state = loaded.unwrap_or_default();
        let (mut app, refit) = {
            let idx = pack_index(&idx_bytes, &ayahs).map_err(|e| format!("{e:?}"))?;
            on_pack(&mut state, &idx);
            let mut app = App::new(state);
            // Fitted here, once: the look-ahead copies of the app inherit it.
            let refit = app.fit_hifz(&idx);
            (app, refit)
        };
        app.cfg = LayoutConfig::x4_full();
        // Bezel insets: how many edge pixels this unit's case hides.
        app.cfg.inset_top = cfg.get_u32("inset_top", app.cfg.inset_top).min(60);
        app.cfg.inset_right = cfg.get_u32("inset_right", app.cfg.inset_right).min(60);
        app.cfg.inset_bottom = cfg.get_u32("inset_bottom", app.cfg.inset_bottom).min(60);
        app.cfg.inset_left = cfg.get_u32("inset_left", app.cfg.inset_left).min(60);
        app.caps = Caps {
            frontlight: caps & CAP_FRONTLIGHT != 0,
            warmth: caps & CAP_FRONTLIGHT != 0,
            reflow: caps & CAP_REFLOW != 0,
            sideways: true,
            wifi: caps & CAP_WIFI != 0,
            clock: caps & CAP_CLOCK != 0,
            stock_slot: caps & CAP_STOCK_SLOT != 0,
            buttons_only: caps & CAP_TOUCH == 0,
            // Only where the panel can show the grays it measures.
            gray_test: cfg.get_u32("gray_test", 0) == 1 && caps & CAP_GRAY != 0,
        };
        app.firmware = (rahl_ota::VERSION, rahl_ota::BUILD);
        app.wifi = read_whole(&format!("{BASE_DIR}/wifi.txt"), 4096)
            .and_then(|b| String::from_utf8(b).ok())
            .map(|t| quran_core::app::WifiConfig::from_text(&t))
            .unwrap_or_default();
        let pack_version = pack_index(&idx_bytes, &ayahs).map(|i| i.version()).unwrap_or(0);
        let cache_kib = cfg.get_u32("cache_kib", CACHE_KIB);
        let pack_hash = fnv64(FNV_OFFSET, &idx_bytes);
        let cfg_hash = fnv64(FNV_OFFSET, cfg.text.as_bytes());
        #[allow(unused_mut)]
        let mut cache = GlyphCache::new(cache_kib as usize * 1024);
        #[cfg(feature = "lowmem")]
        cache.set_raster_limit(RASTER_LIMIT);
        #[cfg(feature = "lowmem")]
        let loader_idx = Rc::clone(&idx_bytes);
        Ok(Reader {
            idx_bytes,
            ayahs,
            pages_len,
            fonts: Fonts::new(PAGE_FONTS),
            #[cfg(not(feature = "lowmem"))]
            loader: SdLoader { paths },
            #[cfg(feature = "lowmem")]
            loader: SdLoader { idx: Rc::clone(&loader_idx) },
            cache,
            app,
            // The original X4 draws a strip at a time into a strip's worth.
            canvas: if cfg!(feature = "lowmem") { Canvas::strip(width, height, 0, 0, 0, 0) } else { Canvas::new(width, height) },
            curve: ToneCurve { gamma: cfg.get_f32("gamma", 0.8), contrast: cfg.get_f32("contrast", 1.0), dark: false },
            bands: ToneBands::from_gray_start(cfg.get_u32("gray_start", 64).clamp(1, 252) as u8),
            // Diffusion needs whole rows in order; strips are columns.
            method: if cfg.get_u32("diffuse", 1) == 0 || cfg!(feature = "lowmem") { ToneMethod::Bands } else { ToneMethod::Diffuse },
            levels: GrayLevels::from_percent(cfg.get_u32("gray_light", 81), cfg.get_u32("gray_dark", 93)),
            threshold: cfg.get_u32("threshold", 110).min(255) as u8,
            gray: caps & CAP_GRAY != 0,
            width,
            height,
            frames: Vec::new(),
            failed: Vec::new(),
            job: None,
            spare: None,
            fonts_for: None,
            fonts_tried: Vec::new(),
            slice_ms: SLICE_MS,
            cards,
            // Unreadable state stays dirty: each save tries the card again.
            dirty: refit || state_unreadable,
            state_unreadable,
            device: String::from(rahl_ota::DEVICE_X4PRO),
            pack_version,
            manifest: None,
            hasher: None,
            pack_hash,
            cfg_hash,
            // double_tap_ms=0 in rahl.cfg: taps act at once, no zooming by touch.
            taps: TapGate::new(cfg.get_u32("double_tap_ms", quran_core::gesture::DOUBLE_TAP_MS).min(1000)),
            record: None,
            anim_due: None,
            strip_record: None,
        })
    }

    /// The ayah the khatam ending shows, read from `ayahs.bin` once (an
    /// unreadable record leaves the ending without its Arabic).
    fn supply_ayah(&mut self) {
        let want = match pack_index(&self.idx_bytes, &self.ayahs) {
            Ok(idx) => self.app.wanted_ayah(&idx),
            Err(_) => None,
        };
        if let Some((ayah, loc)) = want {
            let bytes = read_range(&format!("{PACK_DIR}/ayahs.bin"), loc.offset as usize, loc.len as usize);
            if bytes.is_none() {
                log("ayahs.bin: read failed");
            }
            self.app.give_ayah(ayah, bytes.as_deref().unwrap_or(&[]));
        }
    }

    /// An animating screen (the khatam ending): `RESULT_HELD` while it
    /// runs, so the loop keeps ticking; the next frame `FRAME_MS` after
    /// the panel showed the last (the first tick after a redraw starts the
    /// wait).
    fn anim_poll(&mut self, now: u32) -> i32 {
        let Some(delay) = self.app.frame_delay() else {
            self.anim_due = None;
            return 0;
        };
        match self.anim_due {
            None => {
                self.anim_due = Some(now.wrapping_add(delay));
                RESULT_HELD
            }
            Some(due) if now.wrapping_sub(due) as i32 >= 0 => {
                self.anim_due = None;
                let full = self.app.animate() == Action::Redraw { full: true };
                let more = if self.app.frame_delay().is_some() { RESULT_HELD } else { 0 };
                RESULT_REDRAW | if full { RESULT_FULL } else { 0 } | more
            }
            Some(_) => RESULT_HELD,
        }
    }

    /// The shared fonts and the page's own font: what one frame needs.
    fn ensure_page_font(&mut self, p: u16) {
        for id in quran_pack::SHARED_FONTS {
            self.fonts.ensure(id, true, &mut self.loader);
        }
        self.fonts.ensure_page(p, &mut self.loader);
    }

    /// How coverage becomes a frame for `app`'s settings, `width`×`height`:
    /// four tones, or 1 bpp (the 1-bit setting, or a panel without grays).
    /// Bold's thicker glyphs came from the cache; the curve does the rest.
    fn converter(&self, app: &App, width: usize, height: usize) -> Convert {
        let ink = app.state.settings.ink;
        let curve = self.curve.with_dark(app.state.settings.dark);
        if app.state.settings.onebit || !self.gray {
            Convert::Bw { lum: finish_lut(&curve, ink, true, self.threshold), bits: alloc::vec![0; stride(width) * height], row: 0 }
        } else {
            Convert::Gray(PlanesJob::new(width, height, &curve.with_ink(ink), &self.bands, &self.levels, self.method))
        }
    }

    /// Coverage → panel planes for the current settings.
    fn finish(&mut self) -> Frame {
        if self.app.raw_tones() && self.gray {
            return Frame::Gray(raw_planes(&self.canvas));
        }
        let (width, height) = (self.canvas.width, self.canvas.height);
        let mut to = self.converter(&self.app, width, height);
        to.rows(&self.canvas, height);
        to.into_frame(width, height)
    }

    /// Page `page`'s record from the card. A missing or empty record is
    /// `None` ("no page"); a record that points outside pages.bin (a partial
    /// card copy) is an error, not a panic, so the firmware keeps the screen
    /// instead of restarting into the same page forever.
    fn read_record(&self, page: u16) -> Result<Option<Vec<u8>>, String> {
        let idx = pack_index(&self.idx_bytes, &self.ayahs).map_err(|e| format!("{e:?}"))?;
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
        let idx = pack_index(&self.idx_bytes, &self.ayahs).map_err(|e| format!("{e:?}"))?;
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

    /// The panel mapping for the current screen: a sideways screen goes on
    /// a quarter turn round.
    fn panel_rotation(&self, rotation: i32) -> Rotation {
        match self.app.sideways() {
            Some(left) => Rotation::from_code(rotation).turned(left),
            None => Rotation::from_code(rotation),
        }
    }

    /// Coverage → panel bits for the current settings, a pixel at a time.
    fn strip_tones(&self) -> lowmem::Tones {
        let s = &self.app.state.settings;
        lowmem::Tones::new(self.gray, s.onebit, self.app.raw_tones(), &self.curve.with_dark(s.dark), s.ink, &self.bands, self.threshold)
    }

    /// Draw the current screen's B/W base a strip at a time into `base`,
    /// the whole panel frame, keeping only a strip's canvas (the original
    /// X4). 0 = it has gray tones: [`Reader::render_gray_strips`] then gives
    /// the gray masks; 1 = black and white only.
    #[cfg_attr(not(feature = "lowmem"), allow(dead_code))]
    fn render_base_strips(&mut self, rot: Rotation, base: &mut [u8]) -> Result<i32, String> {
        let reading = self.app.screen == Screen::Reading;
        if reading {
            self.ensure_page_font(self.app.page());
        } else {
            for id in quran_pack::SHARED_FONTS {
                self.fonts.ensure(id, true, &mut self.loader);
            }
            self.supply_ayah();
        }
        self.strip_record = if reading { self.read_record(self.app.page())? } else { None };
        let tones = self.strip_tones();
        let gray = self.draw_strips(|canvas, draw| lowmem::render_base(canvas, rot, &tones, base, draw))?;
        Ok(if gray && tones.is_gray() { 0 } else { 1 })
    }

    /// The gray masks of panel rows `py0 .. py0 + rows` of the screen
    /// [`Reader::render_base_strips`] drew last, into `lsb` and `msb` (those
    /// rows only).
    fn render_gray_strips(&mut self, rot: Rotation, py0: usize, rows: usize, lsb: &mut [u8], msb: &mut [u8]) -> Result<(), String> {
        let tones = self.strip_tones();
        self.draw_strips(|canvas, draw| lowmem::render_gray_strip(canvas, rot, &tones, py0, rows, lsb, msb, draw))
    }

    /// Run `pass` with the canvas set to the current screen's size and a
    /// way to draw the screen into whatever window the canvas holds.
    fn draw_strips<T>(&mut self, pass: impl FnOnce(&mut Canvas, &mut dyn FnMut(&mut Canvas) -> Result<(), String>) -> Result<T, String>) -> Result<T, String> {
        let idx = pack_index(&self.idx_bytes, &self.ayahs).map_err(|e| format!("{e:?}"))?;
        let page = self.strip_record.as_deref().and_then(|b| PageData::parse(b).ok());
        let (w, h) = self.app.screen_size();
        self.canvas.width = w as usize;
        self.canvas.height = h as usize;
        let faces = self.fonts.faces();
        let (app, cache) = (&self.app, &mut self.cache);
        let mut draw = |c: &mut Canvas| app.render(&idx, page.as_ref(), &faces, c, cache).map_err(|e| format!("{e:?}"));
        pass(&mut self.canvas, &mut draw)
    }

    /// The frame for the current screen, using the prefetched one when it
    /// matches (and finishing it when the prefetch is half way through it).
    fn frame(&mut self) -> Result<Rc<Frame>, String> {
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
                self.job_step(&mut || false);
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
        let app = self.app.clone();
        let frame = Rc::new(self.render_app(&app)?);
        if reading {
            self.frames.push((key, Rc::clone(&frame)));
        }
        Ok(frame)
    }

    /// The cached frame for `key`, if there is one.
    fn cached(&self, key: FrameKey) -> Option<Rc<Frame>> {
        self.frames.iter().find(|(k, _)| *k == key).map(|(_, f)| Rc::clone(f))
    }

    /// Forget every cached frame and the prefetch's work (the panel shows
    /// something else for a while: a sleep screen).
    fn clear_frames(&mut self) {
        self.frames.clear();
        self.failed.clear();
        self.job = None;
        self.spare = None;
        self.fonts_for = None;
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
        let idx = pack_index(&self.idx_bytes, &self.ayahs).expect("validated");
        tmp.assume_read();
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
        [self.app.frame_key(), self.turned(Event::Next, pd.as_ref()).frame_key(), self.turned(Event::Prev, pd.as_ref()).frame_key()]
    }

    /// Drop every cached frame a turn from here cannot show, and the
    /// prefetch's work on one.
    fn trim_frames(&mut self) {
        let keep = self.wanted_keys();
        self.frames.retain(|(k, _)| keep.contains(k));
        self.failed.retain(|k| keep.contains(k));
        if self.job.as_ref().is_some_and(|j| !keep.contains(&j.key)) {
            self.spare = self.job.take().map(Job::into_canvas);
        }
    }

    /// One slice of idle work toward the frames a turn from here can need:
    /// the neighbours' fonts first, then the next screen's frame (the
    /// likelier turn), then the previous one's (with a line magnified: the
    /// next and previous lines), each drawn a few glyphs and converted a
    /// band of rows at a time. A slice ends after `slice_ms`, or as soon as
    /// someone waits for the reader lock (`rahl_prefetch_pause`): the
    /// glyph or band it is on is the most a key press waits for. True when
    /// work was done (call again), false when there is nothing left to do
    /// or the prefetch is paused.
    fn prefetch(&mut self) -> bool {
        if self.app.screen != Screen::Reading || PREFETCH_WAITERS.load(Ordering::Acquire) > 0 {
            return false;
        }
        let (t0, slice) = (millis(), self.slice_ms);
        let mut stop = || PREFETCH_WAITERS.load(Ordering::Acquire) > 0 || millis().wrapping_sub(t0) >= slice;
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
            if !self.job_step(&mut stop) || stop() {
                return true;
            }
        }
    }

    /// Load one font a turn from here needs that is not in memory yet: the
    /// shared ones (nothing has loaded them yet when the page came up from
    /// the wake frame), then the current page's and its neighbours' (and
    /// their companions). One per slice, as a card read (~0.2 s) cannot
    /// stop half way. The ones in memory are touched first, so the load
    /// never pushes another of them out. False once every one is loaded or
    /// has been tried.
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

    /// The next neighbour frame to make: not the current screen, not cached,
    /// not failed. Its page record is read here.
    fn next_job(&mut self) -> Option<Job> {
        let cur = self.app.frame_key();
        let rec = self.zoom_record(None);
        let pd = rec.as_deref().and_then(|b| PageData::parse(b).ok());
        for ev in [Event::Next, Event::Prev] {
            let tmp = self.turned(ev, pd.as_ref());
            let key = tmp.frame_key();
            if key == cur || tmp.screen != Screen::Reading || self.frames.iter().any(|(k, _)| *k == key) || self.failed.contains(&key) {
                continue;
            }
            match self.read_record(tmp.page()) {
                Ok(record) => {
                    let canvas = self.spare.take().unwrap_or_else(|| Canvas::new(self.width, self.height));
                    return Some(Job { key, stage: Stage::Draw(PageRender::new(tmp, record, canvas)), began: millis(), busy: 0, slices: 0 });
                }
                Err(e) => {
                    // Remembered, so the caller's "until nothing is left"
                    // loop ends instead of retrying this page for ever.
                    log(&format!("prefetch error: {e}"));
                    self.failed.push(key);
                }
            }
        }
        None
    }

    /// Take the prefetch's job on until it is over or `stop` says to stop
    /// (asked between glyphs, bands of rows and font loads). False when it
    /// stopped half way; true when it is over: its frame cached, or failed
    /// (logged, and not tried again until a turn moves on).
    fn job_step(&mut self, stop: &mut dyn FnMut() -> bool) -> bool {
        let Some(mut job) = self.job.take() else { return true };
        let t0 = millis();
        loop {
            match job.stage {
                Stage::Draw(mut r) => {
                    // Every font the page needs, loaded: the foreground may
                    // have pushed one out since the last slice, and a glyph
                    // without its font would be left out of the frame.
                    let p = r.app().page();
                    let missing = page_fonts(p).find(|&(id, _)| self.loader.has(id) && !self.fonts.contains(id));
                    if let Some((id, pinned)) = missing {
                        if !self.fonts.ensure(id, pinned, &mut self.loader) {
                            log(&format!("prefetch error: page {p}: font {id} would not load"));
                            self.failed.push(job.key);
                            self.spare = Some(r.into_canvas());
                            return true;
                        }
                        job.stage = Stage::Draw(r);
                        if stop() {
                            return self.park(job, t0);
                        }
                        continue;
                    }
                    let idx = pack_index(&self.idx_bytes, &self.ayahs).expect("validated");
                    let faces = self.fonts.faces();
                    let drawn = r.step(&idx, &faces, &mut self.cache, stop);
                    drop(faces);
                    match drawn {
                        Ok(true) => {
                            let to = self.converter(r.app(), r.canvas().width, r.canvas().height);
                            job.stage = Stage::Convert { canvas: r.into_canvas(), to };
                        }
                        Ok(false) => {
                            job.stage = Stage::Draw(r);
                            return self.park(job, t0);
                        }
                        Err(e) => {
                            log(&format!("prefetch error: page {p}: {e:?}"));
                            self.failed.push(job.key);
                            self.spare = Some(r.into_canvas());
                            return true;
                        }
                    }
                }
                Stage::Convert { canvas, mut to } => {
                    if !to.rows(&canvas, BAND_ROWS) {
                        job.stage = Stage::Convert { canvas, to };
                        if stop() {
                            return self.park(job, t0);
                        }
                        continue;
                    }
                    let (w, h) = (canvas.width, canvas.height);
                    self.frames.push((job.key, Rc::new(to.into_frame(w, h))));
                    self.spare = Some(canvas);
                    log(&format!(
                        "prefetch page {} {:?}: {} ms of work in {} slices, ready {} ms after it began (cache {} glyphs, {} KiB)",
                        job.key.page,
                        job.key.view,
                        job.busy + millis().wrapping_sub(t0),
                        job.slices,
                        millis().wrapping_sub(job.began),
                        self.cache.len(),
                        self.cache.used_bytes() / 1024
                    ));
                    return true;
                }
            }
        }
    }

    /// Keep a job that stopped half way, for the next slice; false.
    fn park(&mut self, mut job: Job, t0: u32) -> bool {
        job.busy += millis().wrapping_sub(t0);
        self.job = Some(job);
        false
    }

    /// Save the state. True when, instead, the saved state came back (see
    /// [`Reader::recover_state`]) and the screen must be drawn again.
    fn save_state(&mut self) -> bool {
        if self.app.take_wifi_dirty() && !write_whole(&format!("{BASE_DIR}/wifi.txt"), self.app.wifi.to_text().as_bytes()) {
            log("could not save wifi.txt");
        }
        if self.state_unreadable {
            // Defaults written over saved progress would lose it for good.
            // Stay dirty: the next save tries the card again.
            return self.recover_state();
        }
        if !write_whole(&format!("{BASE_DIR}/state.txt"), self.app.state.to_text().as_bytes()) {
            log("could not save state");
        }
        self.dirty = false;
        false
    }

    /// The state file did not read at start-up; try it again. When it reads
    /// now, it is the reader's state (what changed on the defaults since is
    /// dropped: it was made on the wrong state) and saving works again.
    fn recover_state(&mut self) -> bool {
        let (_, loaded) = read_state();
        let Some(mut state) = loaded else {
            log("state.txt still unreadable: not saved");
            return false;
        };
        let Ok(idx) = pack_index(&self.idx_bytes, &self.ayahs) else { return false };
        on_pack(&mut state, &idx);
        let mut app = App::new(state);
        app.cfg = self.app.cfg.clone();
        app.caps = self.app.caps;
        app.firmware = self.app.firmware;
        app.battery = self.app.battery;
        app.wifi = core::mem::take(&mut self.app.wifi);
        // Records that needed fitting are saved by the next save.
        let fitted = app.fit_hifz(&idx);
        self.app = app;
        self.state_unreadable = false;
        self.dirty = fitted;
        self.frames.clear();
        self.failed.clear();
        self.spare = self.job.take().map(Job::into_canvas);
        log("state.txt reads again: back to the saved state");
        true
    }

    fn has_page(&self, page: u16) -> bool {
        pack_index(&self.idx_bytes, &self.ayahs).ok().and_then(|i| i.page_loc(page).ok()).map(|l| l.len > 0).unwrap_or(false)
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
    /// A tap on a word while a listening session wants words becomes
    /// [`Event::Word`]; any other event is returned as it is.
    fn word_event(&mut self, ev: Event) -> Event {
        let Event::Tap { x, y } = ev else { return ev };
        if !self.app.wants_words() {
            return ev;
        }
        let p = self.app.page();
        self.ensure_page_font(p);
        let Some(rec) = self.page_record() else { return ev };
        let Ok(pd) = PageData::parse(&rec) else { return ev };
        self.app.word_at(&pd, &self.fonts.faces(), x, y).unwrap_or(ev)
    }

    /// Apply an event; `Some(full_refresh)` when the screen must be redrawn.
    fn handle(&mut self, ev: Event) -> Option<bool> {
        let ev = self.word_event(ev);
        let (before, third) = (self.app.page(), self.app.state.settings.third);
        let from_menu = self.app.screen != Screen::Reading;
        let rec = self.zoom_record(Some(ev));
        let pd = rec.as_deref().and_then(|b| PageData::parse(b).ok());
        let idx = pack_index(&self.idx_bytes, &self.ayahs).expect("validated");
        let ev = match (ev, &self.app.screen) {
            (Event::Tap { x, y }, Screen::GoToPage { .. }) => self.app.keypad_event(x, y).unwrap_or(ev),
            _ => ev,
        };
        let in_view = self.app.full_view();
        let dark = self.app.state.settings.dark;
        let action = self.app.handle_page(ev, &idx, pd.as_ref());
        self.skip_missing(before, third);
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
                self.dirty = true;
                if self.save_state() {
                    return Some(true);
                }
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
        self.app.draw_sleep_battery(&mut self.canvas, &card);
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

/// Give `canvas` `w`×`h` pixels, all of them held (portrait and sideways
/// have the same count, so this mostly swaps the dimensions; a canvas left
/// as a strip's window by the strip drawing is made whole again).
fn shape_canvas(canvas: &mut Canvas, w: usize, h: usize) {
    let whole = canvas.top == 0 && canvas.left == 0 && canvas.cols == 0 && canvas.data.len() == w * h;
    if (canvas.width, canvas.height) != (w, h) || !whole {
        canvas.resize(w, h);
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

/// Event ids (see `firmware/include/rahl.h`).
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
/// null on failure (`rahl_error` says why).
#[no_mangle]
pub extern "C" fn rahl_open(caps: u32) -> *mut Reader {
    match Reader::open(caps) {
        Ok(r) => Box::into_raw(Box::new(r)),
        Err(e) => {
            set_error(&e);
            core::ptr::null_mut()
        }
    }
}

/// # Safety
/// `r` must come from `rahl_open` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn rahl_close(r: *mut Reader) {
    if !r.is_null() {
        drop(Box::from_raw(r));
    }
}

/// Last error message (NUL-terminated, static).
#[no_mangle]
pub extern "C" fn rahl_error() -> *const c_char {
    core::ptr::addr_of!(LAST_ERROR) as *const c_char
}

/// Bits returned by `rahl_event`.
pub const RESULT_REDRAW: i32 = 1;
pub const RESULT_FULL: i32 = 2;
/// A tap is held for a possible double tap: call `rahl_tick` until this
/// bit clears.
pub const RESULT_HELD: i32 = 4;

/// Feed one input event. Returns `RESULT_*` bits (0 = nothing to do).
///
/// # Safety
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_event(r: *mut Reader, ev: i32, a: i32, b: i32) -> i32 {
    rahl_event_at(r, ev, a, b, millis())
}

/// `rahl_event` for input that happened at `at_ms` (the millisecond clock),
/// queued while the frontend was busy: double taps are told by these times.
///
/// # Safety
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_event_at(r: *mut Reader, ev: i32, a: i32, b: i32, at_ms: u32) -> i32 {
    let Some(reader) = r.as_mut() else { return 0 };
    let Some(ev) = event_from(ev, a, b) else { return 0 };
    let ev = reader.sideways_event(ev);
    // A tap on the page waits to see whether it is the first of a double
    // tap (the gate hands back what is due now, held taps first).
    let hold = reader.app.holds_taps();
    // When input comes is the device's randomness (the khatam ending's seed).
    reader.app.entropy = reader.app.entropy.rotate_left(7) ^ at_ms ^ millis().wrapping_mul(0x9E37_79B1);
    let mut out = 0;
    for ev in reader.taps.feed_at(ev, at_ms, millis(), hold).into_iter().flatten() {
        out |= result_bits(reader.handle(ev));
    }
    // An animation begun (or skipped to its end): its frames come by ticks,
    // the wait starting once this redraw is on the panel.
    reader.anim_due = None;
    if reader.app.frame_delay().is_some() {
        out |= RESULT_HELD;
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
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_tick(r: *mut Reader) -> i32 {
    let Some(reader) = r.as_mut() else { return 0 };
    let out = match reader.taps.poll(millis()) {
        Some(ev) => result_bits(reader.handle(ev)),
        None => 0,
    };
    let out = out | reader.anim_poll(millis());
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
pub unsafe extern "C" fn rahl_render(r: *mut Reader, base: *mut u8, lsb: *mut u8, msb: *mut u8, rotation: i32) -> i32 {
    let Some(reader) = r.as_mut() else { return -1 };
    if base.is_null() {
        return -1;
    }
    let t = millis();
    // The original X4: the B/W base in strips, the grays by rahl_gray_strip.
    #[cfg(feature = "lowmem")]
    {
        let _ = (lsb, msb);
        let rot = reader.panel_rotation(rotation);
        let (pw, ph) = rot.panel_size(reader.app.screen_size().0 as usize, reader.app.screen_size().1 as usize);
        let base = core::slice::from_raw_parts_mut(base, stride(pw) * ph);
        return match reader.render_base_strips(rot, base) {
            Ok(kind) => {
                log(&format!("page {} {:?} base in strips {} ms {}", reader.app.page(), reader.app.state.settings.view, millis().wrapping_sub(t), if kind == 1 { "bw" } else { "gray" }));
                kind
            }
            Err(e) => {
                set_error(&format!("render: {e}"));
                -1
            }
        };
    }
    #[allow(unreachable_code)]
    let key = reader.app.frame_key();
    let reading = reader.app.screen == Screen::Reading;
    let hit = if !reading {
        ""
    } else if reader.frames.iter().any(|(k, _)| *k == key) {
        " (prefetched)"
    } else if reader.job.as_ref().is_some_and(|j| j.key == key) {
        " (prefetch finished)"
    } else {
        ""
    };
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
                "page {} {:?} render {t_render} ms{hit} rotate {} ms {}",
                reader.app.page(),
                reader.app.state.settings.view,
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

/// The gray masks of panel rows `y0 .. y0 + rows` of the screen the last
/// `rahl_render` drew, into `lsb` and `msb` (`rows` panel rows each, from
/// `y0`), for the original X4 to send to the controller a strip at a time
/// (`writeGrayscalePlaneStrip`). Call for consecutive strips after a
/// `rahl_render` that returned 0, with the same `rotation`; 0 on success.
#[no_mangle]
pub unsafe extern "C" fn rahl_gray_strip(r: *mut Reader, lsb: *mut u8, msb: *mut u8, y0: i32, rows: i32, rotation: i32) -> i32 {
    let Some(reader) = r.as_mut() else { return -1 };
    if lsb.is_null() || msb.is_null() || y0 < 0 || rows <= 0 {
        return -1;
    }
    let rot = reader.panel_rotation(rotation);
    let (w, h) = reader.app.screen_size();
    let (pw, ph) = rot.panel_size(w as usize, h as usize);
    let (y0, rows) = (y0 as usize, (rows as usize).min(ph.saturating_sub(y0 as usize)));
    let n = stride(pw) * rows;
    let (lsb, msb) = (core::slice::from_raw_parts_mut(lsb, n), core::slice::from_raw_parts_mut(msb, n));
    match reader.render_gray_strips(rot, y0, rows, lsb, msb) {
        Ok(()) => 0,
        Err(e) => {
            set_error(&format!("gray strip: {e}"));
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
/// glyph or band of rows it is on); 0 = that caller has the lock now. Calls
/// pair up. Safe to call without the reader lock.
#[no_mangle]
pub extern "C" fn rahl_prefetch_pause(on: i32) {
    #[cfg(target_has_atomic = "32")]
    if on != 0 {
        PREFETCH_WAITERS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = PREFETCH_WAITERS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
    }
    // The original X4's core (riscv32imc) has no atomic read-modify-write.
    // One core, and its reader keeps no neighbour frames to prefetch (see
    // `lowmem`): a load and a store are enough there.
    #[cfg(not(target_has_atomic = "32"))]
    {
        let n = PREFETCH_WAITERS.load(Ordering::Acquire);
        PREFETCH_WAITERS.store(if on != 0 { n + 1 } else { n.saturating_sub(1) }, Ordering::Release);
    }
}

/// Idle work, one slice of it (30 ms at most, less when a caller waits
/// for the reader lock): the neighbouring screens' frames, so a turn either
/// way is a copy. Returns 1 when something was done (call again, the lock
/// let go in between), 0 when there is nothing to do or a caller waits.
///
/// # Safety
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_prefetch(r: *mut Reader) -> i32 {
    // The original X4 has no room for frames drawn ahead.
    if cfg!(feature = "lowmem") {
        return 0;
    }
    let Some(reader) = r.as_mut() else { return 0 };
    reader.prefetch() as i32
}

/// Render the next sleep card like `rahl_render`; -1 when there are none.
///
/// # Safety
/// As `rahl_render`.
#[no_mangle]
pub unsafe extern "C" fn rahl_sleep_card(r: *mut Reader, base: *mut u8, lsb: *mut u8, msb: *mut u8, rotation: i32) -> i32 {
    let Some(reader) = r.as_mut() else { return -1 };
    if base.is_null() || reader.cards.is_none() {
        return -1;
    }
    reader.clear_frames();
    match reader.card_frame() {
        Ok(frame) => emit(&frame, Rotation::from_code(rotation), base, lsb, msb),
        Err(e) => {
            log(&format!("sleep card: {e}"));
            -1
        }
    }
}

/// Drop the prefetched frames (after the panel showed something else).
///
/// # Safety
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_invalidate(r: *mut Reader) {
    if let Some(reader) = r.as_mut() {
        reader.clear_frames();
    }
}

/// Write the state file if it changed since the last save. 1 when the
/// state file, unreadable at start-up, read again here: the reader is back
/// on the saved state and the panel still shows the old one (the next
/// render draws it; a frame on the panel must not be kept as this state's).
///
/// # Safety
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_save(r: *mut Reader) -> i32 {
    match r.as_mut() {
        Some(reader) if reader.dirty => reader.save_state() as i32,
        _ => 0,
    }
}

/// A fingerprint of everything the reading page depends on: the page and
/// its view, the look settings, the bookmark ribbon, the pack, rahl.cfg
/// and this build. A frame the platform kept under the same key (across a
/// sleep or a restart) is the frame `rahl_render` would draw now, so it
/// can go on the panel before anything is rendered. 0 off the page.
///
/// # Safety
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_wake_key(r: *mut Reader) -> u64 {
    let Some(reader) = r.as_ref() else { return 0 };
    // A memorization session draws the page masked; it is not persisted, so
    // its frame must not come back at the next wake.
    if reader.app.screen != Screen::Reading || reader.app.session.is_some() {
        return 0;
    }
    let k = reader.app.frame_key();
    let s = &reader.app.state.settings;
    let mut h = fnv64(FNV_OFFSET, &k.page.to_le_bytes());
    let zoom = k.zoom.map(|z| [1, z.line, z.forward as u8]).unwrap_or([0; 3]);
    let sideways = k.sideways.map(|left| 1 + left as u8).unwrap_or(0);
    let looks = [k.view as u8, sideways, k.third, k.onebit as u8, k.frame as u8, k.ink as u8, s.mode as u8, s.reflow_em_px, k.bookmarked as u8, reader.gray as u8, zoom[0], zoom[1], zoom[2], k.header_progress as u8, k.dark as u8];
    h = fnv64(h, &looks);
    // The day's pages in the header's daily-goal bar.
    let (done, goal) = k.goal.map(|(d, g)| (d + 1, g)).unwrap_or((0, 0));
    h = fnv64(h, &done.to_le_bytes());
    h = fnv64(h, &goal.to_le_bytes());
    h = fnv64(h, &(reader.pages_len as u64).to_le_bytes());
    h = fnv64(h, &reader.pack_hash.to_le_bytes());
    h = fnv64(h, &reader.cfg_hash.to_le_bytes());
    h = fnv64(h, rahl_ota::VERSION.as_bytes());
    h = fnv64(h, &rahl_ota::BUILD.to_le_bytes());
    h.max(1)
}

/// 1 while the page is on screen (not a menu or list).
///
/// # Safety
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_is_reading(r: *mut Reader) -> i32 {
    r.as_ref().map(|r| (r.app.screen == Screen::Reading) as i32).unwrap_or(0)
}

/// # Safety
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_page(r: *mut Reader) -> u16 {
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
/// `r` must come from `rahl_open`.
#[no_mangle]
pub unsafe extern "C" fn rahl_get(r: *mut Reader, key: i32) -> i32 {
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

/// Integer config value from `/rahl/rahl.cfg` for the firmware's own keys.
///
/// # Safety
/// `key` must be a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn rahl_cfg_int(key: *const c_char, default: i32) -> i32 {
    let Ok(key) = CStr::from_ptr(key).to_str() else { return default };
    Config::load().get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// String config value from `/rahl/rahl.cfg` (or `def`) into `out`,
/// NUL-terminated and truncated to `cap`. Returns 1 when the key is set.
///
/// # Safety
/// `key` and `def` NUL-terminated (or `def` null); `out` holds `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn rahl_cfg_str(key: *const c_char, def: *const c_char, out: *mut u8, cap: usize) -> i32 {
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
/// a white 480×800 frame, rotated like `rahl_render`, into `base`
/// (packed 1 bpp, 1 = white). For messages the firmware shows on its own
/// (USB prompt, errors) without a reader instance.
///
/// # Safety
/// `base` must hold a full frame for the rotation.
#[no_mangle]
pub unsafe extern "C" fn rahl_message(base: *mut u8, rotation: i32, l1: *const c_char, l2: *const c_char, l3: *const c_char) {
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
    use quran_core::app::View;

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

    /// Tests that open a reader share the host's state file and the
    /// prefetch's waiter count: one at a time.
    static READER: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A reader on page 1 of the test pack (pages 1-3), its saved state
    /// from an earlier run forgotten; `None` without the pack.
    fn open_reader() -> Option<(std::sync::MutexGuard<'static, ()>, *mut Reader)> {
        if !pack_present() {
            eprintln!("out/pack missing: skipping");
            return None;
        }
        let guard = READER.lock().unwrap_or_else(|e| e.into_inner());
        let _ = std::fs::remove_file(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/rahl_host/state.txt"));
        let r = rahl_open(CAP_FRONTLIGHT | CAP_GRAY);
        assert!(!r.is_null(), "{}", unsafe { CStr::from_ptr(rahl_error()).to_string_lossy() });
        Some((guard, r))
    }

    /// Panel buffers for `rahl_render` (rotation 1).
    fn buffers() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let n = 100 * 480;
        (vec![0u8; n], vec![0u8; n], vec![0u8; n])
    }

    /// The frame `key` as the foreground renders it from scratch.
    unsafe fn rendered(r: *mut Reader, app: &App) -> Rc<Frame> {
        let saved = core::mem::replace(&mut (*r).app, app.clone());
        (*r).clear_frames();
        let f = (*r).frame().unwrap();
        (*r).app = saved;
        (*r).clear_frames();
        f
    }

    /// Only a state file known to be missing is a first run: one whose size
    /// cannot be read (on both probes) is kept from being saved over.
    #[test]
    fn a_state_file_that_cannot_be_measured_is_not_saved_over() {
        assert!(!state_unreadable(FILE_MISSING, false));
        assert!(state_unreadable(-2, false));
        assert!(state_unreadable(120, false));
        assert!(!state_unreadable(120, true));
        let missing = cpath("/rahl/no-such-file.txt");
        assert_eq!(unsafe { x4_file_size(missing.as_ptr()) }, FILE_MISSING);
    }

    #[test]
    fn events_map() {
        assert_eq!(event_from(EV_TAP, 10, 20), Some(Event::Tap { x: 10, y: 20 }));
        assert_eq!(event_from(EV_SWIPE, -100, 0), Some(Event::Swipe { dx: -100 }));
        assert_eq!(event_from(EV_DIGIT, 7, 0), Some(Event::Digit(7)));
        assert_eq!(event_from(99, 0, 0), None);
    }

    /// `RAHL_MESSAGE_PBM=/path cargo test -p quran-x4 message_preview -- --ignored`
    /// writes the USB prompt as a PBM to look at on the host.
    #[test]
    #[ignore]
    fn message_preview() {
        let Ok(path) = std::env::var("RAHL_MESSAGE_PBM") else { return };
        let mut buf = vec![0u8; stride(480) * 800];
        let l1 = CString::new("USB CABLE").unwrap();
        let l2 = CString::new("Tap the top half (or Confirm) to open the card on the computer.").unwrap();
        let l3 = CString::new("Tap the bottom half to keep reading. Connects by itself in 20 s.").unwrap();
        unsafe { rahl_message(buf.as_mut_ptr(), 0, l1.as_ptr(), l2.as_ptr(), l3.as_ptr()) };
        // PBM: 1 = black, so the panel's 1 = white is inverted.
        let mut out = format!("P4\n480 800\n").into_bytes();
        out.extend(buf.iter().map(|b| !b));
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn message_frame_has_ink() {
        let mut buf = vec![0u8; 100 * 480];
        let l1 = CString::new("USB DRIVE?").unwrap();
        unsafe { rahl_message(buf.as_mut_ptr(), 1, l1.as_ptr(), core::ptr::null(), core::ptr::null()) };
        let white: u32 = buf.iter().map(|b| b.count_ones()).sum();
        assert!(white > 100 * 480 * 8 * 9 / 10, "mostly white");
        assert!(white < 100 * 480 * 8, "some ink");
    }

    /// The original X4's strips (B/W base in one pass, gray masks a panel
    /// strip at a time) set exactly the bits the whole-frame path sets with
    /// the same tone method, for every panel mapping and look.
    #[test]
    fn a_screen_in_strips_is_the_frame_drawn_whole() {
        let Some((_one_at_a_time, r)) = open_reader() else { return };
        let looks: [fn(&mut App); 6] = [
            |_| {},
            |a| a.state.settings.ink = quran_core::output::Ink::Bold,
            |a| a.state.settings.onebit = true,
            |a| a.state.settings.dark = true,
            |a| {
                a.caps.sideways = true;
                a.state.settings.sideways = quran_core::app::Sideways::Left;
            },
            |a| a.screen = Screen::Menu { cursor: 1 },
        ];
        unsafe {
            (*r).method = ToneMethod::Bands;
            let base_app = (*r).app.clone();
            for rotation in [1, 2, 0] {
                for (i, look) in looks.iter().enumerate() {
                    for page in [1u16, 2] {
                        let mut app = base_app.clone();
                        app.state.page = page;
                        look(&mut app);
                        (*r).app = app;
                        (*r).clear_frames();
                        let (mut base, mut lsb, mut msb) = buffers();
                        // The whole frame, as the Pro and Classic draw it.
                        let rot = (*r).panel_rotation(rotation);
                        if (*r).app.screen == Screen::Reading {
                            (*r).ensure_page_font((*r).app.page());
                        } else {
                            for id in quran_pack::SHARED_FONTS {
                                (*r).fonts.ensure(id, true, &mut (*r).loader);
                            }
                        }
                        let app = (*r).app.clone();
                        let frame = (*r).render_app(&app).unwrap();
                        let kind = emit(&frame, rot, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr());
                        let mut base2 = vec![0u8; base.len()];
                        let kind2 = (*r).render_base_strips(rot, &mut base2).unwrap();
                        assert_eq!(kind, kind2, "rotation {rotation} look {i} page {page}: kind");
                        assert!(base == base2, "rotation {rotation} look {i} page {page}: base");
                        if kind == 0 {
                            let (w, h) = (*r).app.screen_size();
                            let (pw, ph) = rot.panel_size(w as usize, h as usize);
                            let s = stride(pw);
                            let (mut lsb2, mut msb2) = (vec![0u8; s * ph], vec![0u8; s * ph]);
                            let rows = 48;
                            for y0 in (0..ph).step_by(rows) {
                                let n = rows.min(ph - y0);
                                (*r).render_gray_strips(rot, y0, n, &mut lsb2[y0 * s..(y0 + n) * s], &mut msb2[y0 * s..(y0 + n) * s]).unwrap();
                            }
                            assert!(lsb == lsb2 && msb == msb2, "rotation {rotation} look {i} page {page}: gray masks");
                        }
                    }
                }
            }
            rahl_close(r);
        }
    }

    #[test]
    #[cfg(not(feature = "lowmem"))] // prefetched frames: none on the original X4
    fn reader_renders_and_turns() {
        // Start from the first page every run: the saved page of an earlier
        // run can be the last one in the small test pack.
        let Some((_one_at_a_time, r)) = open_reader() else { return };
        let (mut base, mut lsb, mut msb) = buffers();
        unsafe {
            let kind = rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1);
            assert_eq!(kind, 0, "a page has gray pixels");
            assert!(msb.iter().any(|&b| b != 0));
            let page = rahl_page(r);
            assert_eq!(rahl_prefetch(r), 1);
            assert_eq!(rahl_event(r, EV_NEXT, 0, 0) & RESULT_REDRAW, RESULT_REDRAW);
            assert_eq!(rahl_page(r), page + 1);
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            // Menu, then back.
            assert_ne!(rahl_event(r, EV_MENU, 0, 0), 0);
            assert_eq!(rahl_is_reading(r), 0);
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            assert_eq!(rahl_event(r, EV_BACK, 0, 0), RESULT_REDRAW | RESULT_FULL);
            // Half-page view: the neighbours differ in view, not only page;
            // the prefetch must still settle. With slices that only a waiter
            // ends: the neighbour fonts one a call, then both frames.
            (*r).app.state.settings.view = View::TopHalf;
            (*r).clear_frames();
            (*r).slice_ms = u32::MAX;
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            let mut rounds = 0;
            while rahl_prefetch(r) == 1 {
                rounds += 1;
                assert!(rounds <= 4, "prefetch does not settle in the half-page view");
            }
            assert_eq!((*r).frames.len(), 3);
            assert!((*r).job.is_none() && (*r).spare.is_some());
            // Paused (input waiting for the lock): nothing until every
            // waiter has the lock.
            (*r).frames.clear();
            rahl_prefetch_pause(1);
            rahl_prefetch_pause(1);
            assert_eq!(rahl_prefetch(r), 0);
            rahl_prefetch_pause(0);
            assert_eq!(rahl_prefetch(r), 0, "one waiter left");
            rahl_prefetch_pause(0);
            assert_eq!(rahl_prefetch(r), 1);
            // A frame rendered with another ink weight is not reused.
            let before = (*r).frames.len();
            (*r).app.state.settings.ink = quran_core::output::Ink::Bold;
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            assert!((*r).frames.len() <= before + 1);
            assert!((*r).frames.iter().all(|(k, _)| k.ink == quran_core::output::Ink::Bold || k.page != (*r).app.page() || k.view != View::TopHalf));
            rahl_close(r);
        }
    }

    #[test]
    #[cfg(not(feature = "lowmem"))] // prefetched frames: none on the original X4
    fn prefetched_in_slices_the_frames_are_the_rendered_ones() {
        let Some((_one_at_a_time, r)) = open_reader() else { return };
        let (mut base, mut lsb, mut msb) = buffers();
        unsafe {
            // Page 2, so both neighbours are in the test pack.
            assert_eq!(rahl_event(r, EV_NEXT, 0, 0) & RESULT_REDRAW, RESULT_REDRAW);
            assert_eq!(rahl_page(r), 2);
            for look in 0..3 {
                match look {
                    1 => (*r).app.state.settings.ink = quran_core::output::Ink::Bold,
                    2 => (*r).app.state.settings.onebit = true,
                    _ => {}
                }
                (*r).clear_frames();
                assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
                // One step a call (a glyph, a stage, a band of rows, a
                // font), and between calls the foreground at work: a menu
                // drawn on the shared canvas, the page back from the cache.
                (*r).slice_ms = 0;
                let mut calls = 0;
                while rahl_prefetch(r) == 1 {
                    calls += 1;
                    assert!(calls < 20_000, "the prefetch never settles");
                    if calls % 7 == 0 {
                        assert_ne!(rahl_event(r, EV_MENU, 0, 0), 0);
                        assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
                        assert_ne!(rahl_event(r, EV_BACK, 0, 0), 0);
                        assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
                    }
                }
                assert!(calls > 60, "{calls} calls: not one step a call");
                assert_eq!((*r).frames.len(), 3);
                for ev in [Event::Next, Event::Prev] {
                    let app = (*r).turned(ev, None);
                    let pre = (*r).cached(app.frame_key()).expect("prefetched");
                    assert_eq!(*rendered(r, &app), *pre, "{ev:?} (look {look}) differs from its render");
                    // Rendering cleared the frames; make them again.
                    while rahl_prefetch(r) == 1 {}
                }
            }
            rahl_close(r);
        }
    }

    #[test]
    #[cfg(not(feature = "lowmem"))] // prefetched frames: none on the original X4
    fn after_a_wake_frame_boot_the_prefetch_loads_every_font_it_needs() {
        let Some((_one_at_a_time, r)) = open_reader() else { return };
        unsafe {
            // The page came back from the wake frame: nothing rendered yet,
            // not even the shared fonts loaded.
            assert!(!(*r).fonts.contains(quran_pack::FONT_ID_HAFS));
            (*r).slice_ms = 0;
            let mut calls = 0;
            while rahl_prefetch(r) == 1 {
                calls += 1;
                assert!(calls < 20_000, "the prefetch never settles");
            }
            assert!(quran_pack::SHARED_FONTS.iter().all(|&id| !(*r).loader.has(id) || (*r).fonts.contains(id)));
            let next = (*r).turned(Event::Next, None);
            let pre = (*r).cached(next.frame_key()).expect("prefetched");
            assert_eq!(*rendered(r, &next), *pre, "the prefetched page lacks what the shared fonts draw");
            rahl_close(r);
        }
    }

    #[test]
    #[cfg(not(feature = "lowmem"))] // prefetched frames: none on the original X4
    fn a_turn_onto_a_half_made_frame_finishes_it() {
        let Some((_one_at_a_time, r)) = open_reader() else { return };
        let (mut base, mut lsb, mut msb) = buffers();
        unsafe {
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            let next = (*r).turned(Event::Next, None);
            let want = rendered(r, &next);
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            // Part of the way: past the fonts, a few dozen steps into page 2.
            (*r).slice_ms = 0;
            let mut calls = 0;
            while (*r).job.as_ref().map(|j| j.slices).unwrap_or(0) < 30 {
                assert_eq!(rahl_prefetch(r), 1);
                calls += 1;
                assert!(calls < 1000);
            }
            assert!((*r).job.as_ref().is_some_and(|j| j.key == next.frame_key()));
            assert!((*r).cached(next.frame_key()).is_none());
            assert_eq!(rahl_event(r, EV_NEXT, 0, 0) & RESULT_REDRAW, RESULT_REDRAW);
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            assert!((*r).job.is_none(), "the turn finished the half-made frame");
            assert_eq!(*(*r).cached(next.frame_key()).expect("kept"), *want);
            rahl_close(r);
        }
    }

    #[test]
    #[cfg(not(feature = "lowmem"))] // prefetched frames: none on the original X4
    fn a_bookmark_shows_on_a_page_already_drawn() {
        let Some((_one_at_a_time, r)) = open_reader() else { return };
        let (mut base, mut lsb, mut msb) = buffers();
        unsafe {
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            let before = base.clone();
            assert_ne!(rahl_event(r, EV_BOOKMARK, 0, 0) & RESULT_REDRAW, 0);
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            assert_ne!(base, before, "the ribbon is missing: the cached frame came back");
            assert_ne!(rahl_event(r, EV_BOOKMARK, 0, 0) & RESULT_REDRAW, 0);
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            assert_eq!(base, before);
            rahl_close(r);
        }
    }

    #[test]
    fn the_khatam_ending_animates_by_ticks_and_reads_its_ayah() {
        let Some((_one_at_a_time, r)) = open_reader() else { return };
        let (mut base, mut lsb, mut msb) = buffers();
        unsafe {
            (*r).app.screen = Screen::Progress { cursor: 0 };
            // The Reading progress rows end with the ending's preview.
            assert_ne!(rahl_event(r, EV_UP, 0, 0) & RESULT_REDRAW, 0);
            let out = rahl_event(r, EV_SELECT, 0, 0);
            assert!(matches!((*r).app.screen, Screen::KhatamEnd { step: 0, .. }), "{:?}", (*r).app.screen);
            assert_eq!(out & (RESULT_REDRAW | RESULT_FULL | RESULT_HELD), RESULT_REDRAW | RESULT_FULL | RESULT_HELD);
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
            let idx = pack_index(&(*r).idx_bytes, &(*r).ayahs).unwrap();
            assert_eq!((*r).app.wanted_ayah(&idx), None, "the render read the ayah");
            let (mut frames, mut last) = (1, out);
            let t0 = millis();
            while last & RESULT_HELD != 0 {
                assert!(millis() - t0 < 20_000, "the animation never ended");
                std::thread::sleep(std::time::Duration::from_millis(5));
                last = rahl_tick(r);
                if last & RESULT_REDRAW != 0 {
                    frames += 1;
                    let before = base.clone();
                    assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
                    assert_ne!(base, before, "frame {frames} drew the same");
                }
            }
            assert_eq!(frames, quran_core::progress::finale::FINAL as i32 + 1);
            assert_ne!(last & RESULT_FULL, 0, "the finished screen comes with a full refresh");
            // A key now goes back to Reading progress.
            assert_ne!(rahl_event(r, EV_SELECT, 0, 0) & RESULT_REDRAW, 0);
            assert!(matches!((*r).app.screen, Screen::Progress { .. }));
            rahl_close(r);
        }
    }
}
