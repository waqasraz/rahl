//! The original Xteink X4 (ESP32-C3): 400 KB of RAM, no PSRAM.
//!
//! The reader is the same; what changes is where it keeps things.
//!
//! - Fonts are read a glyph at a time from the `.glf` beside each font on
//!   the card (`quran-build glyphs`, `quran_core::glf`): [`CardFonts`] in
//!   place of `FontStore`, which holds fonts whole.
//! - A screen is drawn a strip at a time, each strip a full render clipped
//!   to its window (`Canvas::set_window`), straight into the panel frame:
//!   there is no room for a 480×800 canvas (375 KB) or for frames kept for
//!   the next turn. The B/W base goes into the SDK's frame buffer in one
//!   pass ([`render_base`]); the two gray planes are drawn again a panel
//!   strip at a time ([`render_gray_strip`]), each strip sent to the
//!   controller as it is made.
//! - Tones are by band edges, each pixel on its own: error diffusion needs
//!   whole rows in order, and a panel strip is a band of columns.

// The other X4s use only the strip drawing (in tests, against their own).
#![cfg_attr(not(feature = "lowmem"), allow(dead_code))]

use alloc::ffi::CString;
use alloc::format;
use core::cell::RefCell;
use alloc::string::String;
use alloc::vec::Vec;

use quran_core::fonts::{FontSource, Glyphs};
use quran_core::glf::{GlfFont, ReadAt};
use quran_core::output::{finish_lut, ToneBands, ToneCurve};
use quran_core::Canvas;
use quran_pack::{AyahTable, AYAH_IDX_SIZE};

use crate::rotate::{stride, Rotation};
use crate::{log, x4_file_read, SdLoader, PACK_DIR};

/// Canvas columns (or rows) drawn per strip: a 480×800 screen in 12
/// strips of 40 × 800 = 32 KB.
pub const STRIP: usize = 40;

// -------------------------------------------------------------------- fonts

/// A file on the card, read at offsets (one open per read: the shim keeps
/// the last file open, so a glyph's two reads cost little).
pub struct CardFile {
    path: CString,
}

impl ReadAt for CardFile {
    fn read_at(&self, offset: u32, buf: &mut [u8]) -> bool {
        if buf.is_empty() {
            return true;
        }
        let n = unsafe { x4_file_read(self.path.as_ptr(), offset, buf.as_mut_ptr(), buf.len() as u32) };
        n >= 0 && n as usize == buf.len()
    }
}

struct Slot {
    id: u16,
    font: GlfFont<CardFile>,
    pinned: bool,
    last_used: u64,
}

/// `FontStore`'s counterpart: the same calls, fonts as `.glf` files read
/// on demand. A shared font holds a few KB (its header and 64 index
/// records), a page font its index (a few KB).
pub struct CardFonts {
    slots: Vec<Slot>,
    max_page_fonts: usize,
    clock: u64,
}

impl CardFonts {
    pub fn new(max_page_fonts: usize) -> Self {
        CardFonts { slots: Vec::new(), max_page_fonts, clock: 0 }
    }

    pub fn contains(&self, id: u16) -> bool {
        self.slots.iter().any(|s| s.id == id)
    }

    /// The `.glf` for a font path of the pack (`fonts/hafs.ttf` →
    /// `fonts/hafs.glf`).
    fn glf_path(path: &str) -> String {
        match path.rsplit_once('.') {
            Some((stem, _)) => format!("{PACK_DIR}/{stem}.glf"),
            None => format!("{PACK_DIR}/{path}.glf"),
        }
    }

    /// Make sure `id` is open. Shared fonts (`pinned`) are never closed.
    pub fn ensure(&mut self, id: u16, pinned: bool, loader: &mut SdLoader) -> bool {
        self.clock += 1;
        if let Some(s) = self.slots.iter_mut().find(|s| s.id == id) {
            s.last_used = self.clock;
            s.pinned |= pinned;
            return true;
        }
        let Some(path) = loader.path(id).map(|p| Self::glf_path(&p)) else {
            return false;
        };
        let Ok(c) = CString::new(path.clone()) else { return false };
        let Some(font) = GlfFont::open(CardFile { path: c }) else {
            log(&format!("font {id} {path} missing or not a .glf (quran-build glyphs)"));
            return false;
        };
        if !pinned {
            while self.slots.iter().filter(|s| !s.pinned).count() >= self.max_page_fonts {
                let victim = self.slots.iter().enumerate().filter(|(_, s)| !s.pinned).min_by_key(|(_, s)| s.last_used).map(|(i, _)| i).unwrap();
                self.slots.swap_remove(victim);
            }
        }
        self.slots.push(Slot { id, font, pinned, last_used: self.clock });
        true
    }

    /// Make sure page `p`'s font is open, and its companion font when the
    /// pack has one.
    pub fn ensure_page(&mut self, p: u16, loader: &mut SdLoader) -> bool {
        let ok = self.ensure(p, false, loader);
        self.ensure(quran_pack::companion_font_id(p), false, loader);
        ok
    }

    pub fn faces(&self) -> CardFaces<'_> {
        CardFaces(self)
    }

    /// Bytes held: (shared fonts, page fonts).
    pub fn resident_bytes(&self) -> (usize, usize) {
        let sum = |pinned: bool| self.slots.iter().filter(|s| s.pinned == pinned).map(|s| s.font.resident_bytes() + core::mem::size_of::<Slot>()).sum();
        (sum(true), sum(false))
    }
}

/// The open fonts, for drawing.
pub struct CardFaces<'a>(&'a CardFonts);

impl FontSource for CardFaces<'_> {
    fn face(&self, font_id: u16) -> Option<&dyn Glyphs> {
        self.0.slots.iter().find(|s| s.id == font_id).map(|s| &s.font as &dyn Glyphs)
    }
}

// -------------------------------------------------------------------- ayahs

/// `pack.idx`'s ayah table (100 KB of the 135) left on the card and read a
/// record at a time; the last one is kept, as the running header asks for
/// the same record on every strip. Not in use on the other X4s, which hold
/// the whole index.
pub struct CardAyahs {
    file: Option<CardFile>,
    off: u32,
    last: RefCell<Option<(u16, [u8; AYAH_IDX_SIZE])>>,
}

impl CardAyahs {
    pub fn none() -> Self {
        CardAyahs { file: None, off: 0, last: RefCell::new(None) }
    }

    /// The table at byte `off` of the file at `path`.
    pub fn on_card(path: &str, off: u32) -> Option<Self> {
        Some(CardAyahs { file: Some(CardFile { path: CString::new(path).ok()? }), off, last: RefCell::new(None) })
    }

    pub fn in_use(&self) -> bool {
        self.file.is_some()
    }
}

impl AyahTable for CardAyahs {
    fn read(&self, ayah: u16, out: &mut [u8; AYAH_IDX_SIZE]) -> bool {
        if let Some((a, rec)) = *self.last.borrow() {
            if a == ayah {
                *out = rec;
                return true;
            }
        }
        let Some(f) = &self.file else { return false };
        if !f.read_at(self.off + ayah as u32 * AYAH_IDX_SIZE as u32, out) {
            return false;
        }
        *self.last.borrow_mut() = Some((ayah, *out));
        true
    }
}

/// For looking up font paths in an index whose ayahs are elsewhere.
pub struct NoAyahs;

impl AyahTable for NoAyahs {
    fn read(&self, _: u16, _: &mut [u8; AYAH_IDX_SIZE]) -> bool {
        false
    }
}

// ------------------------------------------------------------------ strips

/// Where canvas pixel (`x`, `y`) of a `w`×`h` screen lands on the panel.
#[inline]
fn to_panel(rot: Rotation, w: usize, h: usize, x: usize, y: usize) -> (usize, usize) {
    match rot {
        Rotation::None => (x, y),
        Rotation::Cw => (y, w - 1 - x),
        Rotation::Ccw => (h - 1 - y, x),
        Rotation::Half => (w - 1 - x, h - 1 - y),
    }
}

/// The canvas window (`x0, x1, y0, y1`) that panel rows `py0 .. py1` show.
pub fn window_for(rot: Rotation, w: usize, h: usize, py0: usize, py1: usize) -> (usize, usize, usize, usize) {
    match rot {
        Rotation::None => (0, w, py0, py1),
        Rotation::Cw => (w.saturating_sub(py1), w.saturating_sub(py0), 0, h),
        Rotation::Ccw => (py0, py1, 0, h),
        Rotation::Half => (0, w, h.saturating_sub(py1), h.saturating_sub(py0)),
    }
}

/// How coverage becomes the panel's bits: four tones by band edges, or
/// 1 bpp through a luminance table.
pub enum Tones {
    Gray([u8; 256]),
    Bw([u8; 256]),
}

impl Tones {
    pub fn new(gray: bool, onebit: bool, raw: bool, curve: &ToneCurve, ink: quran_core::output::Ink, bands: &ToneBands, threshold: u8) -> Tones {
        if raw && gray {
            // The gray test: exact tones, no curve (as `raw_planes`).
            return Tones::Gray(ToneBands::default().lut(&ToneCurve { gamma: 1.0, contrast: 1.0, dark: false }));
        }
        if onebit || !gray {
            Tones::Bw(finish_lut(curve, ink, true, threshold))
        } else {
            Tones::Gray(bands.lut(&curve.with_ink(ink)))
        }
    }

    /// (white in the base, lsb, msb) for coverage `c`, as `Planes::set`
    /// encodes a tone.
    #[inline]
    fn bits(&self, c: u8) -> (bool, bool, bool) {
        match self {
            Tones::Bw(lum) => (lum[c as usize] >= 128, false, false),
            Tones::Gray(lut) => match lut[c as usize] {
                0 => (true, false, false),
                1 => (false, false, true),
                2 => (false, true, true),
                _ => (false, false, false),
            },
        }
    }

    pub fn is_gray(&self) -> bool {
        matches!(self, Tones::Gray(_))
    }
}

/// What a strip of the screen came to.
#[derive(Default)]
pub struct StripInk {
    /// Some pixel is a gray tone (the gray pass has work to do).
    pub gray: bool,
}

/// Set the bits of `canvas`'s window in panel buffers whose row `py0` is
/// their first: `base` (1 = white), and the gray masks when given. The
/// buffers are not cleared here.
pub fn put_window(canvas: &Canvas, rot: Rotation, tones: &Tones, py0: usize, base: Option<&mut [u8]>, mut gray: Option<(&mut [u8], &mut [u8])>) -> StripInk {
    let (w, h) = (canvas.width, canvas.height);
    let (pw, _) = rot.panel_size(w, h);
    let ps = stride(pw);
    let ((y0, y1), (x0, x1)) = (canvas.rows(), canvas.columns());
    let mut base = base;
    let mut ink = StripInk::default();
    for y in y0 as usize..y1 as usize {
        for x in x0 as usize..x1 as usize {
            let c = canvas.data[canvas.index(x as i32, y as i32).unwrap()];
            let (white, lsb, msb) = tones.bits(c);
            ink.gray |= msb;
            let (px, py) = to_panel(rot, w, h, x, y);
            let i = (py - py0) * ps + px / 8;
            let m = 0x80u8 >> (px % 8);
            if white {
                if let Some(b) = base.as_deref_mut() {
                    b[i] |= m;
                }
            }
            if let Some((l, ms)) = gray.as_mut() {
                if lsb {
                    l[i] |= m;
                }
                if msb {
                    ms[i] |= m;
                }
            }
        }
    }
    ink
}

/// Draw a screen a strip at a time into `canvas` (its window moved along)
/// with `draw`, and its B/W base into `base`, the whole panel frame
/// (cleared first). True when the screen has gray tones.
pub fn render_base(canvas: &mut Canvas, rot: Rotation, tones: &Tones, base: &mut [u8], draw: &mut dyn FnMut(&mut Canvas) -> Result<(), String>) -> Result<bool, String> {
    let (w, h) = (canvas.width, canvas.height);
    let (_, ph) = rot.panel_size(w, h);
    base.fill(0);
    let mut gray = false;
    let mut py = 0;
    while py < ph {
        let py1 = (py + STRIP).min(ph);
        let (x0, x1, y0, y1) = window_for(rot, w, h, py, py1);
        canvas.set_window(x0, x1, y0, y1);
        draw(canvas)?;
        gray |= put_window(canvas, rot, tones, 0, Some(base), None).gray;
        py = py1;
    }
    Ok(gray)
}

/// Draw panel rows `py0 .. py0 + rows` of a screen into `canvas` and set
/// its gray masks in `lsb` and `msb` (those rows only, cleared first).
#[allow(clippy::too_many_arguments)]
pub fn render_gray_strip(canvas: &mut Canvas, rot: Rotation, tones: &Tones, py0: usize, rows: usize, lsb: &mut [u8], msb: &mut [u8], draw: &mut dyn FnMut(&mut Canvas) -> Result<(), String>) -> Result<(), String> {
    let (w, h) = (canvas.width, canvas.height);
    let (_, ph) = rot.panel_size(w, h);
    lsb.fill(0);
    msb.fill(0);
    let mut py = py0;
    let end = (py0 + rows).min(ph);
    while py < end {
        let py1 = (py + STRIP).min(end);
        let (x0, x1, y0, y1) = window_for(rot, w, h, py, py1);
        canvas.set_window(x0, x1, y0, y1);
        draw(canvas)?;
        put_window(canvas, rot, tones, py0, None, Some((lsb, msb)));
        py = py1;
    }
    Ok(())
}
