//! The C ABI for Wi-Fi, the clock and updates.
//!
//! The firmware owns the radio, the RTC and the flash; the library owns the
//! screens and every decision. The loop on the C side is:
//!
//! 1. before handling input or rendering, `midad_set_time` (0 when the RTC
//!    holds no valid time) and `midad_set_battery`;
//! 2. after `midad_event` and the redraw, `midad_take_request`: when it is
//!    not `REQ_NONE`, the "working" screen is already showing; do the work
//!    (Wi-Fi up, joined to `midad_wifi_target`) and answer with one of the
//!    `midad_reply_*` calls, redrawing on `RESULT_REDRAW`; repeat until no
//!    request is left, then switch Wi-Fi off;
//! 3. to install: `midad_update_file` names the file to fetch, every chunk
//!    goes to the OTA partition and to `midad_hash_update`, and only when
//!    `midad_hash_ok` says the bytes are the signed release does the boot
//!    slot change.
//!
//! The sleep clock is redrawn once a minute by a wake from deep sleep that
//! never opens the reader or the card: `midad_clock_blob` packs what the
//! face depends on (zone rule, format, Hijri correction, insets) for RTC
//! memory, and `midad_clock_face` / `midad_clock_minute` draw from it.

use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, CStr};

use quran_core::app::{parse_networks, Action, Reply, Request, UpdateInfo, ZONE_AUTO};
use quran_core::clock::{self, Insets, Layout, Prefs};
use quran_core::output::{pack_1bpp, to_1bit, ToneCurve};
use quran_core::time::Tz;
use quran_core::Canvas;

use crate::rotate::{rotate_set, stride, Rotation};
use crate::{emit, log, millis, set_error, Frame, Reader, RESULT_FULL, RESULT_REDRAW};

pub const REQ_NONE: i32 = 0;
pub const REQ_SCAN: i32 = 1;
pub const REQ_JOIN: i32 = 2;
pub const REQ_SYNC: i32 = 3;
pub const REQ_CHECK: i32 = 4;
pub const REQ_INSTALL: i32 = 5;

unsafe fn cstr<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    CStr::from_ptr(p).to_str().ok()
}

/// Copy `s` into a C buffer of `cap` bytes, NUL-terminated (truncated).
unsafe fn put_str(s: &str, out: *mut u8, cap: usize) {
    if out.is_null() || cap == 0 {
        return;
    }
    let n = s.len().min(cap - 1);
    core::ptr::copy_nonoverlapping(s.as_ptr(), out, n);
    *out.add(n) = 0;
}

impl Reader {
    /// The app's answer to a reply → `RESULT_*` bits for the firmware.
    fn answer(&mut self, action: Action) -> i32 {
        match action {
            Action::None => 0,
            Action::Redraw { full } => RESULT_REDRAW | if full { RESULT_FULL } else { 0 },
            Action::Save => {
                self.save_state();
                RESULT_REDRAW
            }
        }
    }
}

/// The current time in Unix seconds, or 0 when the clock was never set.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_set_time(r: *mut Reader, utc: i64) {
    if let Some(r) = r.as_mut() {
        r.app.now = (utc >= midad_ota::TIME_FLOOR - 86_400).then_some(utc);
    }
}

/// Battery charge 0..=100, or -1 when unknown.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_set_battery(r: *mut Reader, pct: i32) {
    if let Some(r) = r.as_mut() {
        r.app.battery = (0..=100).contains(&pct).then_some(pct as u8);
    }
}

/// The device id updates are fetched for ("x4pro", "x4c").
///
/// # Safety
/// `r` must come from `midad_open`; `id` NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn midad_set_device(r: *mut Reader, id: *const c_char) {
    if let (Some(r), Some(id)) = (r.as_mut(), cstr(id)) {
        if midad_ota::is_safe_id(id) {
            r.device = String::from(id);
        }
    }
}

/// The next piece of work (`REQ_*`), taken off the app.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_take_request(r: *mut Reader) -> i32 {
    let Some(r) = r.as_mut() else { return REQ_NONE };
    match r.app.take_request() {
        None => REQ_NONE,
        Some(Request::Scan) => REQ_SCAN,
        Some(Request::Join) => REQ_JOIN,
        Some(Request::SyncTime) => REQ_SYNC,
        Some(Request::CheckUpdate) => REQ_CHECK,
        Some(Request::Install) => REQ_INSTALL,
    }
}

/// The network to join (the one being set up, else the saved one).
/// Returns 1 and fills both buffers, or 0 when none is set.
///
/// # Safety
/// `r` must come from `midad_open`; buffers hold `*_cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn midad_wifi_target(r: *mut Reader, ssid: *mut u8, ssid_cap: usize, pass: *mut u8, pass_cap: usize) -> i32 {
    let Some(r) = r.as_ref() else { return 0 };
    let w = r.app.join_target();
    if !w.is_set() {
        return 0;
    }
    put_str(&w.ssid, ssid, ssid_cap);
    put_str(&w.password, pass, pass_cap);
    1
}

/// The POSIX rule of the time zone in effect (empty when none is set),
/// NUL-terminated into `out`; returns 1 when a zone is set. The firmware
/// stamps its developer log with local time.
///
/// # Safety
/// `r` must come from `midad_open`; `out` holds `cap` bytes (or is null).
#[no_mangle]
pub unsafe extern "C" fn midad_zone_posix(r: *mut Reader, out: *mut u8, cap: usize) -> i32 {
    let posix = r.as_ref().map(|r| r.app.state.time.posix.as_str()).unwrap_or("");
    put_str(posix, out, cap);
    (!posix.is_empty()) as i32
}

/// 1 when the time zone comes from the update server's guess.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_zone_auto(r: *mut Reader) -> i32 {
    r.as_ref().map(|r| (r.app.state.time.zone == ZONE_AUTO) as i32).unwrap_or(0)
}

/// 1 when the daily upkeep (clock, update check) is due.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_upkeep_due(r: *mut Reader) -> i32 {
    let Some(r) = r.as_ref() else { return 0 };
    match r.app.now {
        Some(now) => r.app.upkeep_due(now) as i32,
        None => (r.app.caps.wifi && r.app.wifi.is_set()) as i32,
    }
}

/// When the next daily upkeep is due (Unix seconds), for the sleep timer;
/// 0 when there is none (no network set up, or the clock is not set).
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_upkeep_at(r: *mut Reader) -> i64 {
    let Some(r) = r.as_ref() else { return 0 };
    match r.app.now {
        Some(now) => r.app.upkeep_at(now).map(|t| t.max(1)).unwrap_or(0),
        None => 0,
    }
}

/// Queue the daily upkeep (no screen changes); serve it like any request.
/// The try is remembered (`midad_save` writes it, whatever the outcome).
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_start_upkeep(r: *mut Reader) {
    if let Some(r) = r.as_mut() {
        r.app.start_upkeep();
        r.dirty = true;
    }
}

/// Networks in range: one per line, `rssi<TAB>secure 0/1<TAB>ssid`.
///
/// # Safety
/// `r` must come from `midad_open`; `list` NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn midad_reply_networks(r: *mut Reader, list: *const c_char) -> i32 {
    let Some(r) = r.as_mut() else { return 0 };
    let mut text = String::new();
    if !list.is_null() {
        // Line by line: a name that is not UTF-8 (it could not be joined
        // by name either) drops its own line, not the whole list.
        for line in CStr::from_ptr(list).to_bytes().split(|&b| b == b'\n') {
            if let Ok(l) = core::str::from_utf8(line) {
                text.push_str(l);
                text.push('\n');
            }
        }
    }
    let nets = parse_networks(&text);
    let a = r.app.reply(Reply::Networks(nets));
    r.answer(a)
}

/// The network accepted the credentials.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_reply_joined(r: *mut Reader) -> i32 {
    let Some(r) = r.as_mut() else { return 0 };
    let a = r.app.reply(Reply::Joined);
    r.answer(a)
}

/// The clock is set to `utc`; `tz` / `posix` are the server's zone guess
/// (null or empty when there was none).
///
/// # Safety
/// `r` must come from `midad_open`; strings NUL-terminated or null.
#[no_mangle]
pub unsafe extern "C" fn midad_reply_time(r: *mut Reader, utc: i64, tz: *const c_char, posix: *const c_char) -> i32 {
    let Some(r) = r.as_mut() else { return 0 };
    let zone = match (cstr(tz).filter(|s| !s.is_empty()), cstr(posix).filter(|s| !s.is_empty())) {
        (Some(t), Some(p)) if Tz::parse(p).is_some() => Some((String::from(t), String::from(p))),
        _ => None,
    };
    let a = r.app.reply(Reply::Time { utc, zone });
    r.answer(a)
}

/// Download progress.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_reply_progress(r: *mut Reader, done: u32, total: u32) -> i32 {
    let Some(r) = r.as_mut() else { return 0 };
    let a = r.app.reply(Reply::Progress { done: done as u64, total: total as u64 });
    r.answer(a)
}

/// The request failed; `why` is shown to the user.
///
/// # Safety
/// `r` must come from `midad_open`; `why` NUL-terminated.
#[no_mangle]
pub unsafe extern "C" fn midad_reply_failed(r: *mut Reader, why: *const c_char) -> i32 {
    let Some(r) = r.as_mut() else { return 0 };
    let why = cstr(why).unwrap_or("failed");
    log(&alloc::format!("request failed: {why}"));
    let a = r.app.reply(Reply::Failed(String::from(why)));
    r.answer(a)
}

/// The manifest the server sent for this device: verified here (release
/// key, device, channel, build, the pack on the card) and turned into the
/// update check's answer. A manifest that does not verify is a failure.
///
/// # Safety
/// `r` must come from `midad_open`; `text` holds `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn midad_reply_manifest(r: *mut Reader, text: *const u8, len: usize) -> i32 {
    let Some(r) = r.as_mut() else { return 0 };
    let bytes = if text.is_null() { &[][..] } else { core::slice::from_raw_parts(text, len) };
    let reply = match take_manifest(r, bytes) {
        Ok(info) => Reply::Update(info),
        Err(why) => Reply::Failed(why),
    };
    let a = r.app.reply(reply);
    r.answer(a)
}

/// The manifest for an install the app asked for after a restart (it
/// remembers the version found, not the signed manifest): verify and keep
/// it. Returns 1 when it is a newer release this device can install, and
/// the install goes ahead without the app hearing of it; otherwise 0, the
/// app has been answered (up to date, needs a pack, or why it failed) and
/// `*result` holds that answer's MIDAD_RESULT_* bits.
///
/// # Safety
/// `r` must come from `midad_open`; `text` holds `len` bytes; `result` is
/// valid or null.
#[no_mangle]
pub unsafe extern "C" fn midad_take_manifest(r: *mut Reader, text: *const u8, len: usize, result: *mut i32) -> i32 {
    let Some(r) = r.as_mut() else { return 0 };
    let bytes = if text.is_null() { &[][..] } else { core::slice::from_raw_parts(text, len) };
    let reply = match take_manifest(r, bytes) {
        Ok(UpdateInfo::Available { .. }) => return 1,
        Ok(info) => Reply::Update(info),
        Err(why) => Reply::Failed(why),
    };
    let a = r.app.reply(reply);
    let bits = r.answer(a);
    if !result.is_null() {
        *result = bits;
    }
    0
}

/// Once per boot: is the signature code itself sound on this chip?
fn signatures_work() -> bool {
    static mut TESTED: u8 = 0; // 0 untested, 1 good, 2 broken
    // SAFETY: the C side calls the library from one task at a time (the
    // reader lock).
    unsafe {
        if TESTED == 0 {
            let t = millis();
            TESTED = if midad_ota::self_test() { 1 } else { 2 };
            log(&alloc::format!("signature self-test: {} in {} ms", if TESTED == 1 { "ok" } else { "FAILED" }, millis().wrapping_sub(t)));
        }
        TESTED == 1
    }
}

/// Verify a manifest and keep it when it is a release this device can
/// install. `Err` is a sentence for the user.
fn take_manifest(r: &mut Reader, bytes: &[u8]) -> Result<UpdateInfo, String> {
    r.manifest = None;
    if !signatures_work() {
        return Err(String::from("This build cannot check update signatures; update it over USB."));
    }
    let m = midad_ota::verify(bytes, &midad_ota::keys::RELEASE).map_err(|e| {
        log(&alloc::format!("manifest: {e}"));
        alloc::format!("The update server's answer was not valid ({e}).")
    })?;
    log(&alloc::format!("manifest: {} build {} ({}), running build {}", m.device, m.build, m.version, midad_ota::BUILD));
    let info = match midad_ota::verdict(&m, &r.device, midad_ota::CHANNEL_STABLE, midad_ota::BUILD, r.pack_version) {
        midad_ota::Verdict::Newer => UpdateInfo::Available { build: m.build, version: m.version.clone(), size: m.size, notes: m.notes.clone() },
        midad_ota::Verdict::NeedsPack { min, max } => UpdateInfo::NeedsPack { version: m.version.clone(), min, max },
        midad_ota::Verdict::UpToDate => UpdateInfo::UpToDate,
        midad_ota::Verdict::Mismatch => return Err(String::from("The server sent a release for another device.")),
    };
    if matches!(info, UpdateInfo::Available { .. }) {
        r.manifest = Some(m);
    }
    Ok(info)
}

/// What to download for an install: writes the file's server path
/// (`/v1/files/…`) and its size and build. Returns 1, or 0 when no
/// verified newer release is known (check first).
///
/// # Safety
/// `r` must come from `midad_open`; `path` holds `cap` bytes; each out
/// pointer is valid or null.
#[no_mangle]
pub unsafe extern "C" fn midad_update_file(r: *mut Reader, path: *mut u8, cap: usize, size: *mut u32, build: *mut u32) -> i32 {
    let Some(r) = r.as_ref() else { return 0 };
    let Some(m) = r.manifest.as_ref() else { return 0 };
    put_str(&alloc::format!("/v1/files/{}/{}/{}", m.device, m.build, m.file), path, cap);
    if !size.is_null() {
        *size = m.size.min(u32::MAX as u64) as u32;
    }
    if !build.is_null() {
        *build = m.build;
    }
    1
}

/// Start hashing a download.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_hash_begin(r: *mut Reader) {
    if let Some(r) = r.as_mut() {
        r.hasher = Some((midad_ota::Hasher::new(), 0));
    }
}

/// Add a chunk of the download.
///
/// # Safety
/// `r` must come from `midad_open`; `data` holds `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn midad_hash_update(r: *mut Reader, data: *const u8, len: usize) {
    if let (Some(r), false) = (r.as_mut(), data.is_null()) {
        if let Some((h, n)) = r.hasher.as_mut() {
            h.update(core::slice::from_raw_parts(data, len));
            *n += len as u64;
        }
    }
}

/// 1 when the bytes hashed are exactly the signed release (size and
/// SHA-256), else 0. Ends the hash.
///
/// # Safety
/// `r` must come from `midad_open`.
#[no_mangle]
pub unsafe extern "C" fn midad_hash_ok(r: *mut Reader) -> i32 {
    let Some(r) = r.as_mut() else { return 0 };
    let (Some((h, n)), Some(m)) = (r.hasher.take(), r.manifest.as_ref()) else { return 0 };
    let ok = n == m.size && h.finish() == m.sha256;
    if !ok {
        log(&alloc::format!("download of build {} does not match its manifest ({n} of {} bytes)", m.build, m.size));
    }
    ok as i32
}

/// This firmware's version (NUL-terminated into `out`); returns the build.
///
/// # Safety
/// `out` holds `cap` bytes (or is null).
#[no_mangle]
pub unsafe extern "C" fn midad_version(out: *mut u8, cap: usize) -> u32 {
    put_str(midad_ota::VERSION, out, cap);
    midad_ota::BUILD
}

/// Unix time below which the clock counts as never set.
#[no_mangle]
pub extern "C" fn midad_time_floor() -> i64 {
    midad_ota::TIME_FLOOR
}

/// Render the sleep screen like `midad_render`. Returns the frame kind
/// (0 gray, 1 B/W) plus 4 when it is the clock (the firmware then wakes
/// each minute to move it on), or -1 when there is nothing to show (no
/// clock and no hadith cards: leave the page up). The reading progress is
/// drawn once: nothing on it changes until the reader reads again.
///
/// # Safety
/// As `midad_render`.
#[no_mangle]
pub unsafe extern "C" fn midad_sleep_screen(r: *mut Reader, base: *mut u8, lsb: *mut u8, msb: *mut u8, rotation: i32) -> i32 {
    let Some(reader) = r.as_mut() else { return -1 };
    if base.is_null() {
        return -1;
    }
    if reader.app.sleep_progress() {
        if let Ok(idx) = quran_pack::PackIndex::parse(&reader.idx_bytes) {
            let t = millis();
            reader.frames.clear();
            let mut c = Canvas::new(reader.width, reader.height);
            if reader.app.draw_sleep_progress(&idx, &mut c) {
                let frame = if reader.gray { Frame::Gray(quran_core::progress::face::planes(&c)) } else { bw_frame(&c) };
                log(&alloc::format!("sleep progress drawn in {} ms", millis().wrapping_sub(t)));
                return emit(&frame, Rotation::from_code(rotation), base, lsb, msb);
            }
        }
    }
    if reader.app.sleep_clock() {
        if let (Some(a), Some(now)) = (clock::assets::embedded(), reader.app.now) {
            reader.frames.clear();
            let l = reader.app.clock_layout();
            let face = reader.app.clock_face(now, reader.app.battery);
            let mut c = Canvas::new(reader.width, reader.height);
            clock::draw(&mut c, &a, &face, &l);
            let frame = if reader.gray { Frame::Gray(clock::planes(&c, &l)) } else { bw_frame(&c) };
            return emit(&frame, Rotation::from_code(rotation), base, lsb, msb) | 4;
        }
    }
    crate::midad_sleep_card(r, base, lsb, msb, rotation)
}

fn bw_frame(c: &Canvas) -> Frame {
    let lum = to_1bit(c, &ToneCurve::default(), 128);
    Frame::Bw { width: c.width, height: c.height, bits: pack_1bpp(&lum, c.width, c.height) }
}

// ------------------------------------------------------------- clock blob

const BLOB_VERSION: u8 = 1;
const BLOB_MAX: usize = 96;

/// What the clock face needs, packed for RTC memory:
/// `version, flags (1 = 24 h, 2 = Arabic digits, 4 = gray panel),
/// hijri_adjust, page (u16), insets top/right/bottom/left (u8 each),
/// width, height (u16), posix_len, posix bytes`.
struct Blob {
    prefs: Prefs,
    gray: bool,
    page: u16,
    insets: Insets,
    width: u32,
    height: u32,
    tz: Tz,
}

fn parse_blob(b: &[u8]) -> Option<Blob> {
    if b.len() < 14 || b[0] != BLOB_VERSION {
        return None;
    }
    let flags = b[1];
    let n = b[13] as usize;
    let posix = core::str::from_utf8(b.get(14..14 + n)?).ok()?;
    Some(Blob {
        prefs: Prefs { h24: flags & 1 != 0, arabic_digits: flags & 2 != 0, hijri_adjust: (b[2] as i8).clamp(-2, 2) },
        gray: flags & 4 != 0,
        page: u16::from_le_bytes([b[3], b[4]]),
        insets: Insets { top: b[5] as u32, right: b[6] as u32, bottom: b[7] as u32, left: b[8] as u32 },
        width: u16::from_le_bytes([b[9], b[10]]) as u32,
        height: u16::from_le_bytes([b[11], b[12]]) as u32,
        tz: if n == 0 { Tz::UTC } else { Tz::parse(posix)? },
    })
    .filter(|bl| (100..=2000).contains(&bl.width) && (100..=2000).contains(&bl.height))
}

/// Pack the clock's settings for RTC memory; returns the length (0 on
/// failure). The firmware passes the bytes back to `midad_clock_face` and
/// `midad_clock_minute` on the wakes that redraw the clock.
///
/// # Safety
/// `r` must come from `midad_open`; `out` holds `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn midad_clock_blob(r: *mut Reader, out: *mut u8, cap: usize) -> usize {
    let Some(r) = r.as_ref() else { return 0 };
    let p = r.app.clock_prefs();
    let c = r.app.cfg;
    let posix = r.app.state.time.posix.as_bytes();
    if posix.len() > BLOB_MAX - 14 || out.is_null() || cap < 14 + posix.len() {
        return 0;
    }
    let mut b: Vec<u8> = Vec::with_capacity(BLOB_MAX);
    b.push(BLOB_VERSION);
    b.push(p.h24 as u8 | (p.arabic_digits as u8) << 1 | (r.gray as u8) << 2);
    b.push(p.hijri_adjust as u8);
    b.extend_from_slice(&r.app.state.page.to_le_bytes());
    for v in [c.inset_top, c.inset_right, c.inset_bottom, c.inset_left] {
        b.push(v.min(255) as u8);
    }
    b.extend_from_slice(&(c.width as u16).to_le_bytes());
    b.extend_from_slice(&(c.height as u16).to_le_bytes());
    b.push(posix.len() as u8);
    b.extend_from_slice(posix);
    core::ptr::copy_nonoverlapping(b.as_ptr(), out, b.len());
    b.len()
}

/// Draw the whole clock face from a blob at `utc` (battery -1 = unknown),
/// like `midad_render`: 0 gray planes, 1 B/W, -1 bad blob.
///
/// # Safety
/// `blob` holds `len` bytes; buffers hold a full frame for the rotation.
#[no_mangle]
pub unsafe extern "C" fn midad_clock_face(blob: *const u8, len: usize, utc: i64, battery: i32, base: *mut u8, lsb: *mut u8, msb: *mut u8, rotation: i32) -> i32 {
    if blob.is_null() || base.is_null() {
        return -1;
    }
    let Some(b) = parse_blob(core::slice::from_raw_parts(blob, len)) else {
        set_error("bad clock blob");
        return -1;
    };
    let Some(a) = clock::assets::embedded() else { return -1 };
    let l = Layout::new(b.width, b.height, b.insets);
    let battery = (0..=100).contains(&battery).then_some(battery as u8);
    let face = clock::face_at(utc, &b.tz, &b.prefs, battery, Some(b.page));
    let mut c = Canvas::new(b.width as usize, b.height as usize);
    clock::draw(&mut c, &a, &face, &l);
    let frame = if b.gray { Frame::Gray(clock::planes(&c, &l)) } else { bw_frame(&c) };
    emit(&frame, Rotation::from_code(rotation), base, lsb, msb)
}

/// The two B/W panel frames for moving the clock from `utc_old` to
/// `utc_new`: the time box as it shows now (`old_base`) and as it should
/// (`new_base`), white everywhere else. The firmware loads `old_base` as
/// the controller's previous frame and refreshes to `new_base`, so only
/// the digits that changed are driven. Returns 0, or -1 on a bad blob.
///
/// # Safety
/// `blob` holds `len` bytes; both buffers hold a full B/W frame.
#[no_mangle]
pub unsafe extern "C" fn midad_clock_minute(blob: *const u8, len: usize, utc_old: i64, utc_new: i64, old_base: *mut u8, new_base: *mut u8, rotation: i32) -> i32 {
    if blob.is_null() || old_base.is_null() || new_base.is_null() {
        return -1;
    }
    let Some(b) = parse_blob(core::slice::from_raw_parts(blob, len)) else { return -1 };
    let Some(a) = clock::assets::embedded() else { return -1 };
    let l = Layout::new(b.width, b.height, b.insets);
    let (w, h) = (b.width as usize, b.height as usize);
    let rot = Rotation::from_code(rotation);
    let (pw, ph) = rot.panel_size(w, h);
    let n = stride(pw) * ph;
    let mut c = Canvas::new(w, h);
    for (t, out) in [(utc_old, old_base), (utc_new, new_base)] {
        let face = clock::face_at(t, &b.tz, &b.prefs, None, Some(b.page));
        // Only the time box is drawn and converted (as `clock::planes`
        // would, black and white): this runs on every minute's wake.
        clock::draw_time(&mut c, &a, &face, &l);
        let bits = clock::time_bits(&c, &l);
        let out = core::slice::from_raw_parts_mut(out, n);
        out.fill(0);
        rotate_set(&bits, w, h, rot, out);
    }
    0
}

/// The panel rectangle the minute's refresh drives: the time box turned
/// like the frame, widened to whole bytes along the panel's rows (the
/// controllers address columns eight at a time). Only this window is
/// refreshed, so the rest of the face (its grays included) is left exactly
/// as the full refresh drew it; the layout keeps everything but the time
/// out of it (tested below).
pub(crate) fn clock_window(l: &Layout, rot: Rotation) -> (u16, u16, u16, u16) {
    let (w, h) = (l.width as i32, l.height as i32);
    let t = l.time;
    let (x0, y0) = (t.x.max(0), t.y.max(0));
    let (x1, y1) = ((t.x + t.w).min(w), (t.y + t.h).min(h));
    // Panel x range [px0, px1), y range [py0, py1); see rotate.rs.
    let (px0, px1, py0, py1) = match rot {
        Rotation::Cw => (y0, y1, w - x1, w - x0),
        Rotation::Ccw => (h - y1, h - y0, x0, x1),
        Rotation::Half => (w - x1, w - x0, h - y1, h - y0),
        Rotation::None => (x0, x1, y0, y1),
    };
    let (pw, _) = rot.panel_size(w as usize, h as usize);
    let ax0 = px0 / 8 * 8;
    let ax1 = ((px1 + 7) / 8 * 8).min(pw as i32);
    (ax0 as u16, py0 as u16, (ax1 - ax0).max(0) as u16, (py1 - py0).max(0) as u16)
}

/// `clock_window` for a blob: x, y, w, h in panel pixels. Returns 0, or -1
/// on a bad blob.
///
/// # Safety
/// `blob` holds `len` bytes; the four outputs are valid.
#[no_mangle]
pub unsafe extern "C" fn midad_clock_window(blob: *const u8, len: usize, rotation: i32, x: *mut u16, y: *mut u16, w: *mut u16, h: *mut u16) -> i32 {
    if blob.is_null() || x.is_null() || y.is_null() || w.is_null() || h.is_null() {
        return -1;
    }
    let Some(b) = parse_blob(core::slice::from_raw_parts(blob, len)) else { return -1 };
    let l = Layout::new(b.width, b.height, b.insets);
    let (wx, wy, ww, wh) = clock_window(&l, Rotation::from_code(rotation));
    *x = wx;
    *y = wy;
    *w = ww;
    *h = wh;
    0
}

/// 1 when moving the clock from `utc_old` to `utc_new` needs the whole face
/// redrawn (a full refresh): the local date changed (the day name and both
/// dates), or the local hour turned (a clean refresh against ghosting once
/// an hour), or nothing is known about what is shown. 0 when the time box
/// alone will do, -1 on a bad blob.
///
/// # Safety
/// `blob` holds `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn midad_clock_needs_full(blob: *const u8, len: usize, utc_old: i64, utc_new: i64) -> i32 {
    if blob.is_null() {
        return -1;
    }
    let Some(b) = parse_blob(core::slice::from_raw_parts(blob, len)) else { return -1 };
    if utc_old <= 0 || utc_new < utc_old || utc_new - utc_old > 3600 {
        return 1;
    }
    let (a, z) = (b.tz.local(utc_old), b.tz.local(utc_new));
    (a.date != z.date || a.hour != z.hour) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The minute refresh drives only `clock_window`: anything else of the
    /// face inside it (the window is wider than the box, to whole bytes)
    /// would be driven to white each minute and fade away.
    #[test]
    fn minute_window_holds_only_the_time() {
        let a = clock::assets::embedded().expect("clock.bin");
        let face = |h24: bool, arabic_digits: bool, battery: Option<u8>| clock::Face {
            hour: 23,
            minute: 58,
            weekday: 3,
            day: 30,
            month: 9,
            year: 2026,
            hijri_day: 18,
            hijri_month: 4,
            hijri_year: 1448,
            h24,
            arabic_digits,
            battery,
            page: Some(604),
        };
        for insets in [
            Insets { top: 10, right: 8, bottom: 4, left: 8 },
            Insets { top: 9, right: 7, bottom: 3, left: 7 },
            Insets { top: 0, right: 0, bottom: 0, left: 0 },
            Insets { top: 24, right: 20, bottom: 16, left: 20 },
            Insets { top: 60, right: 60, bottom: 60, left: 60 },
        ] {
            let l = Layout::new(480, 800, insets);
            let t = l.time;
            for f in [face(false, false, Some(80)), face(true, true, None), face(false, true, Some(5))] {
                let mut c = Canvas::new(480, 800);
                clock::draw(&mut c, &a, &f, &l);
                for rot in [Rotation::Cw, Rotation::Ccw] {
                    let (wx, wy, ww, wh) = clock_window(&l, rot);
                    assert!(wx % 8 == 0 && ww % 8 == 0 && ww > 0 && wh > 0, "{insets:?} {rot:?}: {wx},{wy} {ww}x{wh}");
                    let (pw, ph) = rot.panel_size(480, 800);
                    assert!(wx as usize + ww as usize <= pw && wy as usize + wh as usize <= ph);
                    for py in wy as i32..(wy + wh) as i32 {
                        for px in wx as i32..(wx + ww) as i32 {
                            // Back to portrait (the inverse of rotate.rs).
                            let (x, y) = match rot {
                                Rotation::Cw => (479 - py, px),
                                _ => (py, 799 - px),
                            };
                            let in_box = x >= t.x && x < t.x + t.w && y >= t.y && y < t.y + t.h;
                            assert!(in_box || c.get(x as usize, y as usize) == 0, "{insets:?} {rot:?}: face ink at {x},{y} in the window, outside the box {t:?}");
                        }
                    }
                    // And the window holds the whole box.
                    for (x, y) in [(t.x, t.y), (t.x + t.w - 1, t.y + t.h - 1)] {
                        let (px, py) = match rot {
                            Rotation::Cw => (y, 479 - x),
                            _ => (799 - y, x),
                        };
                        assert!(px >= wx as i32 && px < (wx + ww) as i32 && py >= wy as i32 && py < (wy + wh) as i32, "{rot:?}: box corner {x},{y} outside the window");
                    }
                }
            }
        }
    }

    #[test]
    fn blob_round_trip_and_minute_frames() {
        let mut app = quran_core::app::App::new(quran_core::app::Persisted::default());
        app.state.settings.clock_24h = true;
        app.state.settings.hijri_adjust = -1;
        app.state.page = 453;
        app.state.time.posix = String::from("MST7MDT,M3.2.0,M11.1.0");
        // A reader without a pack: only the fields the blob reads matter.
        let blob = {
            let p = app.clock_prefs();
            let mut b = alloc::vec![BLOB_VERSION, p.h24 as u8 | (p.arabic_digits as u8) << 1 | 4, p.hijri_adjust as u8];
            b.extend_from_slice(&453u16.to_le_bytes());
            b.extend_from_slice(&[10, 8, 4, 8]);
            b.extend_from_slice(&480u16.to_le_bytes());
            b.extend_from_slice(&800u16.to_le_bytes());
            let posix = app.state.time.posix.as_bytes();
            b.push(posix.len() as u8);
            b.extend_from_slice(posix);
            b
        };
        let parsed = parse_blob(&blob).unwrap();
        assert!(parsed.prefs.h24 && parsed.gray);
        assert_eq!((parsed.prefs.hijri_adjust, parsed.page, parsed.width, parsed.height), (-1, 453, 480, 800));
        assert_eq!(parsed.insets.top, 10);
        assert!(parse_blob(&blob[..10]).is_none());

        let n = stride(800) * 480;
        let (mut old, mut new) = (alloc::vec![0u8; n], alloc::vec![0u8; n]);
        let t = 1_793_402_520; // 2026-10-30, a minute boundary
        let rc = unsafe { midad_clock_minute(blob.as_ptr(), blob.len(), t, t + 60, old.as_mut_ptr(), new.as_mut_ptr(), 1) };
        assert_eq!(rc, 0);
        assert_ne!(old, new, "the minute changed");
        let black = |v: &[u8]| v.iter().map(|b| b.count_zeros()).sum::<u32>();
        assert!(black(&old) > 1000 && black(&new) > 1000, "digits are drawn");
        let (mut base, mut lsb, mut msb) = (alloc::vec![0u8; n], alloc::vec![0u8; n], alloc::vec![0u8; n]);
        let kind = unsafe { midad_clock_face(blob.as_ptr(), blob.len(), t, 77, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) };
        assert_eq!(kind, 0, "the face has gray ornaments");
        // Edmonton (CST6 from 2026-11-01; MST7MDT in this blob): 22:59 → 23:00
        // local turns the hour, 23:00 → 23:01 does not.
        let at = |h: i64, m: i64| 1_793_404_800 + (h + 6) * 3600 + m * 60; // 2026-10-31 local (MDT, UTC-6)
        let full = |a: i64, b: i64| unsafe { midad_clock_needs_full(blob.as_ptr(), blob.len(), a, b) };
        assert_eq!(full(at(22, 59), at(23, 0)), 1);
        assert_eq!(full(at(23, 0), at(23, 1)), 0);
        assert_eq!(full(0, at(23, 1)), 1, "unknown starting point");
        assert_eq!(full(at(23, 1), at(23, 1) + 7200), 1, "a long gap");
    }
}
