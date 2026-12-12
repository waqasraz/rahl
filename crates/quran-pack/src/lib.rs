//! Quran render-pack format.
//!
//! The pack is produced on a PC by `quran-build` and consumed by both the
//! desktop simulator and the ESP32-S3 firmware through `quran-core`.
//! All multi-byte integers are little-endian; every record has a fixed size
//! so readers can seek directly and parse without copying.
//!
//! See `docs/pack-format.md` for the authoritative description.

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

pub const MAGIC: [u8; 4] = *b"QRPK";
pub const VERSION: u16 = 3;
/// Oldest pack version this reader accepts. Version 2 packs (the 1421H
/// Mushaf, before the basmalah and ornament fonts) have the same records.
pub const MIN_VERSION: u16 = 2;

pub const PAGE_COUNT: u16 = 604;
pub const AYAH_COUNT: u16 = 6236;
pub const SURAH_COUNT: u16 = 114;
pub const JUZ_COUNT: u16 = 30;
pub const LINES_PER_PAGE: u8 = 15;

/// Font ids: page fonts are `1..=604`; shared fonts use fixed ids.
pub const FONT_ID_HAFS: u16 = 0;
pub const FONT_ID_SURAH_NAMES: u16 = 605;
/// The 1441H basmalah (four word glyphs), drawn on basmalah lines.
pub const FONT_ID_BASMALAH: u16 = 606;
/// Surah header frame and ayah number ring (see [`ORNAMENT_FRAME`]).
pub const FONT_ID_ORNAMENTS: u16 = 607;

/// Font id of page `p`'s companion: that page's QUL V4 *tajweed* font,
/// which the pack carries only when QUL's plain V4 font for the page lacks a
/// glyph (pages 307 and 351 as of 2026-10). Its colour glyphs are stored as
/// their layer glyphs, so a reader draws them like any other, all black.
pub const fn companion_font_id(page: u16) -> u16 {
    COMPANION_FONT_BASE + page
}
pub const COMPANION_FONT_BASE: u16 = 1000;

/// Fonts every screen may need; frontends keep them loaded (a pack that
/// lacks one, e.g. version 2 without the basmalah and ornaments fonts, just
/// skips it).
pub const SHARED_FONTS: [u16; 4] = [FONT_ID_HAFS, FONT_ID_SURAH_NAMES, FONT_ID_BASMALAH, FONT_ID_ORNAMENTS];

/// Ornaments font codepoints.
pub const ORNAMENT_FRAME: char = '\u{E000}';
pub const ORNAMENT_RING: char = '\u{E001}';

pub const HEADER_SIZE: usize = 64;
pub const FONT_REC_SIZE: usize = 48;
pub const SURAH_REC_SIZE: usize = 32;
pub const SURAH_NAME_LEN: usize = 18;
pub const JUZ_REC_SIZE: usize = 8;
pub const PAGE_IDX_SIZE: usize = 8;
pub const AYAH_IDX_SIZE: usize = 16;
pub const PAGE_HEADER_SIZE: usize = 16;
pub const LINE_REC_SIZE: usize = 16;
pub const GLYPH_REC_SIZE: usize = 16;
pub const AYAH_HEADER_SIZE: usize = 8;

pub const FONT_PATH_LEN: usize = 32;

/// `GlyphRec::flags` bits.
pub const GLYPH_WORD_START: u16 = 1 << 0;
/// Glyph is an ayah-end marker (ayah number).
pub const GLYPH_AYAH_END: u16 = 1 << 1;
/// Glyph is an inter-word space (Mode B); dropped at line ends.
pub const GLYPH_SPACE: u16 = 1 << 2;
/// Glyph may start a new line (Mode B break opportunity).
pub const GLYPH_BREAK_BEFORE: u16 = 1 << 3;

pub const NO_AYAH: u16 = 0xFFFF;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackError {
    TooShort,
    BadMagic,
    BadVersion(u16),
    OutOfRange,
    Corrupt(&'static str),
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackError::TooShort => write!(f, "pack data too short"),
            PackError::BadMagic => write!(f, "bad pack magic"),
            PackError::BadVersion(v) => write!(f, "unsupported pack version {v}"),
            PackError::OutOfRange => write!(f, "index out of range"),
            PackError::Corrupt(what) => write!(f, "corrupt pack: {what}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for PackError {}

// ---------------------------------------------------------------------------
// Little-endian helpers
// ---------------------------------------------------------------------------

#[inline]
fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
#[inline]
fn i16_at(b: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([b[o], b[o + 1]])
}
#[inline]
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
#[inline]
fn i32_at(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

struct Put<'a>(&'a mut Vec<u8>);
impl Put<'_> {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn zeros(&mut self, n: usize) {
        self.0.extend(core::iter::repeat(0u8).take(n));
    }
}

fn slice(b: &[u8], off: usize, len: usize) -> Result<&[u8], PackError> {
    b.get(off..off.checked_add(len).ok_or(PackError::OutOfRange)?)
        .ok_or(PackError::TooShort)
}

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FontKind {
    Page = 0,
    Hafs = 1,
    SurahNames = 2,
    Basmalah = 3,
    Ornaments = 4,
    PageCompanion = 5,
}

impl FontKind {
    fn from_u8(v: u8) -> Result<Self, PackError> {
        Ok(match v {
            0 => FontKind::Page,
            1 => FontKind::Hafs,
            2 => FontKind::SurahNames,
            3 => FontKind::Basmalah,
            4 => FontKind::Ornaments,
            5 => FontKind::PageCompanion,
            _ => return Err(PackError::Corrupt("font kind")),
        })
    }
}

/// One entry in the font table. `path` is relative to the pack directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontRec {
    pub id: u16,
    pub kind: FontKind,
    pub units_per_em: u16,
    pub ascender: i16,
    pub descender: i16,
    pub line_gap: i16,
    pub path: String,
}

impl FontRec {
    pub fn parse(b: &[u8]) -> Result<Self, PackError> {
        if b.len() < FONT_REC_SIZE {
            return Err(PackError::TooShort);
        }
        let path_bytes = &b[16..16 + FONT_PATH_LEN];
        let end = path_bytes.iter().position(|&c| c == 0).unwrap_or(FONT_PATH_LEN);
        let path = core::str::from_utf8(&path_bytes[..end])
            .map_err(|_| PackError::Corrupt("font path utf8"))?;
        Ok(FontRec {
            id: u16_at(b, 0),
            kind: FontKind::from_u8(b[2])?,
            units_per_em: u16_at(b, 4),
            ascender: i16_at(b, 6),
            descender: i16_at(b, 8),
            line_gap: i16_at(b, 10),
            path: String::from(path),
        })
    }

    fn write(&self, out: &mut Vec<u8>) {
        let mut p = Put(out);
        p.u16(self.id);
        p.u8(self.kind as u8);
        p.u8(0);
        p.u16(self.units_per_em);
        p.i16(self.ascender);
        p.i16(self.descender);
        p.i16(self.line_gap);
        p.zeros(4);
        let bytes = self.path.as_bytes();
        assert!(bytes.len() < FONT_PATH_LEN, "font path too long: {}", self.path);
        p.0.extend_from_slice(bytes);
        p.zeros(FONT_PATH_LEN - bytes.len());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurahRec {
    /// 1-based surah number.
    pub id: u16,
    pub first_page: u16,
    pub last_page: u16,
    /// Global 0-based ayah index of the first ayah.
    pub first_ayah: u16,
    pub ayah_count: u16,
    /// Glyph id of the surah name in the surah-names font (0 if unavailable).
    pub name_glyph: u16,
    /// True when a basmalah line precedes the surah (all but 1 and 9).
    pub bismillah_pre: bool,
    /// Transliterated name, ASCII, e.g. "Al-Baqarah" (for the page header).
    pub name: String,
}

impl SurahRec {
    pub fn parse(b: &[u8]) -> Result<Self, PackError> {
        if b.len() < SURAH_REC_SIZE {
            return Err(PackError::TooShort);
        }
        let nb = &b[14..14 + SURAH_NAME_LEN];
        let end = nb.iter().position(|&c| c == 0).unwrap_or(SURAH_NAME_LEN);
        let name = core::str::from_utf8(&nb[..end]).map_err(|_| PackError::Corrupt("surah name utf8"))?;
        Ok(SurahRec {
            id: u16_at(b, 0),
            first_page: u16_at(b, 2),
            last_page: u16_at(b, 4),
            first_ayah: u16_at(b, 6),
            ayah_count: u16_at(b, 8),
            name_glyph: u16_at(b, 10),
            bismillah_pre: b[12] != 0,
            name: String::from(name),
        })
    }
    fn write(&self, out: &mut Vec<u8>) {
        let mut p = Put(out);
        p.u16(self.id);
        p.u16(self.first_page);
        p.u16(self.last_page);
        p.u16(self.first_ayah);
        p.u16(self.ayah_count);
        p.u16(self.name_glyph);
        p.u8(self.bismillah_pre as u8);
        p.u8(0);
        let bytes = self.name.as_bytes();
        assert!(bytes.len() < SURAH_NAME_LEN, "surah name too long: {}", self.name);
        p.0.extend_from_slice(bytes);
        p.zeros(SURAH_NAME_LEN - bytes.len());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JuzRec {
    pub id: u16,
    pub first_page: u16,
    pub first_ayah: u16,
}

impl JuzRec {
    pub fn parse(b: &[u8]) -> Result<Self, PackError> {
        if b.len() < JUZ_REC_SIZE {
            return Err(PackError::TooShort);
        }
        Ok(JuzRec { id: u16_at(b, 0), first_page: u16_at(b, 2), first_ayah: u16_at(b, 4) })
    }
    fn write(&self, out: &mut Vec<u8>) {
        let mut p = Put(out);
        p.u16(self.id);
        p.u16(self.first_page);
        p.u16(self.first_ayah);
        p.zeros(2);
    }
}

/// Location of a record inside `pages.bin` / `ayahs.bin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc {
    pub offset: u32,
    pub len: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AyahIdx {
    pub loc: Loc,
    pub surah: u8,
    /// 1-based ayah number within the surah.
    pub ayah: u16,
    pub page: u16,
}

impl AyahIdx {
    pub fn parse(b: &[u8]) -> Result<Self, PackError> {
        if b.len() < AYAH_IDX_SIZE {
            return Err(PackError::TooShort);
        }
        Ok(AyahIdx {
            loc: Loc { offset: u32_at(b, 0), len: u32_at(b, 4) },
            surah: b[8],
            ayah: u16_at(b, 10),
            page: u16_at(b, 12),
        })
    }
    fn write(&self, out: &mut Vec<u8>) {
        let mut p = Put(out);
        p.u32(self.loc.offset);
        p.u32(self.loc.len);
        p.u8(self.surah);
        p.u8(0);
        p.u16(self.ayah);
        p.u16(self.page);
        p.zeros(2);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LineKind {
    Ayah = 0,
    SurahHeader = 1,
    Basmalah = 2,
    Empty = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LineAlign {
    Justify = 0,
    Center = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineRec {
    pub kind: LineKind,
    pub align: LineAlign,
    /// Surah number for `SurahHeader` / `Basmalah`, else 0.
    pub surah: u16,
    /// Range into the page's glyph array.
    pub glyph_start: u16,
    pub glyph_count: u16,
    /// Sum of x_advance over the line, in font units of `font_id`.
    pub advance: i32,
    /// Font of the line's glyphs (page font, HAFS, or surah names).
    pub font_id: u16,
}

impl LineRec {
    pub fn parse(b: &[u8]) -> Result<Self, PackError> {
        if b.len() < LINE_REC_SIZE {
            return Err(PackError::TooShort);
        }
        let kind = match b[0] {
            0 => LineKind::Ayah,
            1 => LineKind::SurahHeader,
            2 => LineKind::Basmalah,
            3 => LineKind::Empty,
            _ => return Err(PackError::Corrupt("line kind")),
        };
        let align = match b[1] {
            0 => LineAlign::Justify,
            1 => LineAlign::Center,
            _ => return Err(PackError::Corrupt("line align")),
        };
        Ok(LineRec {
            kind,
            align,
            surah: u16_at(b, 2),
            glyph_start: u16_at(b, 4),
            glyph_count: u16_at(b, 6),
            advance: i32_at(b, 8),
            font_id: u16_at(b, 12),
        })
    }
    fn write(&self, out: &mut Vec<u8>) {
        let mut p = Put(out);
        p.u8(self.kind as u8);
        p.u8(self.align as u8);
        p.u16(self.surah);
        p.u16(self.glyph_start);
        p.u16(self.glyph_count);
        p.i32(self.advance);
        p.u16(self.font_id);
        p.zeros(2);
    }
}

/// One positioned glyph, in font units, in **logical (reading) order**.
///
/// Layout is right-to-left: start the pen at the right margin, and for each
/// glyph do `pen -= x_advance; draw at (pen + x_offset, baseline - y_offset)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GlyphRec {
    pub font_id: u16,
    pub glyph_id: u16,
    pub x_advance: i16,
    pub x_offset: i16,
    pub y_offset: i16,
    pub flags: u16,
    /// Global 0-based ayah index, or `NO_AYAH`.
    pub ayah: u16,
    /// Mode A: 1-based word position within the ayah. Mode B: cluster (char index).
    pub cluster: u16,
}

impl GlyphRec {
    #[inline]
    pub fn parse(b: &[u8]) -> Result<Self, PackError> {
        if b.len() < GLYPH_REC_SIZE {
            return Err(PackError::TooShort);
        }
        Ok(GlyphRec {
            font_id: u16_at(b, 0),
            glyph_id: u16_at(b, 2),
            x_advance: i16_at(b, 4),
            x_offset: i16_at(b, 6),
            y_offset: i16_at(b, 8),
            flags: u16_at(b, 10),
            ayah: u16_at(b, 12),
            cluster: u16_at(b, 14),
        })
    }
    fn write(&self, out: &mut Vec<u8>) {
        let mut p = Put(out);
        p.u16(self.font_id);
        p.u16(self.glyph_id);
        p.i16(self.x_advance);
        p.i16(self.x_offset);
        p.i16(self.y_offset);
        p.u16(self.flags);
        p.u16(self.ayah);
        p.u16(self.cluster);
    }
    #[inline]
    pub fn is_word_start(&self) -> bool {
        self.flags & GLYPH_WORD_START != 0
    }
    #[inline]
    pub fn is_ayah_end(&self) -> bool {
        self.flags & GLYPH_AYAH_END != 0
    }
    #[inline]
    pub fn is_space(&self) -> bool {
        self.flags & GLYPH_SPACE != 0
    }
    #[inline]
    pub fn can_break_before(&self) -> bool {
        self.flags & GLYPH_BREAK_BEFORE != 0
    }
}

// ---------------------------------------------------------------------------
// Reader: pack.idx
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Header {
    page_count: u16,
    ayah_count: u16,
    surah_count: u16,
    juz_count: u16,
    font_count: u16,
    fonts_off: u32,
    surahs_off: u32,
    juzs_off: u32,
    pages_off: u32,
    ayahs_off: u32,
}

/// The ayah table of a `pack.idx` kept somewhere other than in memory (the
/// original X4 reads its records from the card): record `ayah` (0-based)
/// into `out`, false if it cannot.
pub trait AyahTable {
    fn read(&self, ayah: u16, out: &mut [u8; AYAH_IDX_SIZE]) -> bool;
}

/// Zero-copy view over `pack.idx`.
#[derive(Clone, Copy)]
pub struct PackIndex<'a> {
    data: &'a [u8],
    h: Header,
    /// Where the ayah table is when `data` stops before it.
    ayahs: Option<&'a dyn AyahTable>,
}

impl<'a> PackIndex<'a> {
    /// Where the ayah table starts, if `head` (the start of a `pack.idx`)
    /// has a header and the table comes after every other one: then
    /// `head[..that]` and an [`AyahTable`] make a whole index
    /// ([`PackIndex::parse_with_ayahs`]).
    pub fn ayahs_last(head: &[u8]) -> Option<usize> {
        if head.len() < HEADER_SIZE || head[0..4] != MAGIC {
            return None;
        }
        let ayahs = u32_at(head, 36) as usize;
        let others = [20, 24, 28, 32].iter().map(|&o| u32_at(head, o) as usize);
        others.into_iter().all(|o| o < ayahs).then_some(ayahs)
    }

    /// A `pack.idx` whose bytes stop where its ayah table begins (see
    /// [`PackIndex::ayahs_last`]), the table read through `ayahs`.
    pub fn parse_with_ayahs(data: &'a [u8], ayahs: &'a dyn AyahTable) -> Result<Self, PackError> {
        let mut idx = Self::parse_tables(data, false)?;
        idx.ayahs = Some(ayahs);
        Ok(idx)
    }

    pub fn parse(data: &'a [u8]) -> Result<Self, PackError> {
        Self::parse_tables(data, true)
    }

    fn parse_tables(data: &'a [u8], with_ayahs: bool) -> Result<Self, PackError> {
        if data.len() < HEADER_SIZE {
            return Err(PackError::TooShort);
        }
        if data[0..4] != MAGIC {
            return Err(PackError::BadMagic);
        }
        let version = u16_at(data, 4);
        if !(MIN_VERSION..=VERSION).contains(&version) {
            return Err(PackError::BadVersion(version));
        }
        let h = Header {
            page_count: u16_at(data, 8),
            ayah_count: u16_at(data, 10),
            surah_count: u16_at(data, 12),
            juz_count: u16_at(data, 14),
            font_count: u16_at(data, 16),
            fonts_off: u32_at(data, 20),
            surahs_off: u32_at(data, 24),
            juzs_off: u32_at(data, 28),
            pages_off: u32_at(data, 32),
            ayahs_off: u32_at(data, 36),
        };
        let idx = PackIndex { data, h, ayahs: None };
        // Validate that every table fits.
        slice(data, h.fonts_off as usize, h.font_count as usize * FONT_REC_SIZE)?;
        slice(data, h.surahs_off as usize, h.surah_count as usize * SURAH_REC_SIZE)?;
        slice(data, h.juzs_off as usize, h.juz_count as usize * JUZ_REC_SIZE)?;
        slice(data, h.pages_off as usize, h.page_count as usize * PAGE_IDX_SIZE)?;
        if with_ayahs {
            slice(data, h.ayahs_off as usize, h.ayah_count as usize * AYAH_IDX_SIZE)?;
        }
        Ok(idx)
    }

    /// The pack format version (`MIN_VERSION..=VERSION`); an update names
    /// the versions it reads, so a device checks this before installing.
    pub fn version(&self) -> u16 {
        u16_at(self.data, 4)
    }
    pub fn page_count(&self) -> u16 {
        self.h.page_count
    }
    pub fn ayah_count(&self) -> u16 {
        self.h.ayah_count
    }
    pub fn surah_count(&self) -> u16 {
        self.h.surah_count
    }
    pub fn juz_count(&self) -> u16 {
        self.h.juz_count
    }
    pub fn font_count(&self) -> u16 {
        self.h.font_count
    }

    pub fn font_at(&self, i: u16) -> Result<FontRec, PackError> {
        if i >= self.h.font_count {
            return Err(PackError::OutOfRange);
        }
        FontRec::parse(slice(self.data, self.h.fonts_off as usize + i as usize * FONT_REC_SIZE, FONT_REC_SIZE)?)
    }

    /// Linear search by font id (the table is small: ≤ 606 entries).
    pub fn font_by_id(&self, id: u16) -> Option<FontRec> {
        (0..self.h.font_count).filter_map(|i| self.font_at(i).ok()).find(|f| f.id == id)
    }

    pub fn fonts(&self) -> impl Iterator<Item = FontRec> + '_ {
        (0..self.h.font_count).filter_map(move |i| self.font_at(i).ok())
    }

    /// `surah` is 1-based.
    pub fn surah(&self, surah: u16) -> Result<SurahRec, PackError> {
        if surah == 0 || surah > self.h.surah_count {
            return Err(PackError::OutOfRange);
        }
        let i = surah as usize - 1;
        SurahRec::parse(slice(self.data, self.h.surahs_off as usize + i * SURAH_REC_SIZE, SURAH_REC_SIZE)?)
    }

    /// `juz` is 1-based.
    pub fn juz(&self, juz: u16) -> Result<JuzRec, PackError> {
        if juz == 0 || juz > self.h.juz_count {
            return Err(PackError::OutOfRange);
        }
        let i = juz as usize - 1;
        JuzRec::parse(slice(self.data, self.h.juzs_off as usize + i * JUZ_REC_SIZE, JUZ_REC_SIZE)?)
    }

    /// `page` is 1-based. Returns the location inside `pages.bin`
    /// (`len == 0` when the page is not present in this pack).
    pub fn page_loc(&self, page: u16) -> Result<Loc, PackError> {
        if page == 0 || page > self.h.page_count {
            return Err(PackError::OutOfRange);
        }
        let b = slice(self.data, self.h.pages_off as usize + (page as usize - 1) * PAGE_IDX_SIZE, PAGE_IDX_SIZE)?;
        Ok(Loc { offset: u32_at(b, 0), len: u32_at(b, 4) })
    }

    /// `ayah` is the global 0-based ayah index.
    pub fn ayah_idx(&self, ayah: u16) -> Result<AyahIdx, PackError> {
        if ayah >= self.h.ayah_count {
            return Err(PackError::OutOfRange);
        }
        if let Some(t) = self.ayahs {
            let mut rec = [0u8; AYAH_IDX_SIZE];
            if !t.read(ayah, &mut rec) {
                return Err(PackError::Corrupt("ayah record unreadable"));
            }
            return AyahIdx::parse(&rec);
        }
        AyahIdx::parse(slice(self.data, self.h.ayahs_off as usize + ayah as usize * AYAH_IDX_SIZE, AYAH_IDX_SIZE)?)
    }
}

// ---------------------------------------------------------------------------
// Reader: one page record from pages.bin
// ---------------------------------------------------------------------------

/// Zero-copy view over one page record (the bytes at `PackIndex::page_loc`).
#[derive(Clone, Copy)]
pub struct PageData<'a> {
    data: &'a [u8],
    page: u16,
    font_id: u16,
    line_count: u8,
    glyph_count: u16,
    word_gap: u16,
}

impl<'a> PageData<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, PackError> {
        if data.len() < PAGE_HEADER_SIZE {
            return Err(PackError::TooShort);
        }
        let page = u16_at(data, 0);
        let font_id = u16_at(data, 2);
        let line_count = data[4];
        let glyph_count = u16_at(data, 6);
        let word_gap = u16_at(data, 8);
        let need = PAGE_HEADER_SIZE + line_count as usize * LINE_REC_SIZE + glyph_count as usize * GLYPH_REC_SIZE;
        if data.len() < need {
            return Err(PackError::TooShort);
        }
        Ok(PageData { data, page, font_id, line_count, glyph_count, word_gap })
    }

    pub fn page(&self) -> u16 {
        self.page
    }
    /// The page's own font id (== page number).
    pub fn font_id(&self) -> u16 {
        self.font_id
    }
    /// Share of the text width, in thousandths, that inter-word gaps take on
    /// the page's widest line; 0 when the pack does not say (version 2).
    pub fn word_gap(&self) -> u16 {
        self.word_gap
    }
    pub fn line_count(&self) -> u8 {
        self.line_count
    }
    pub fn glyph_count(&self) -> u16 {
        self.glyph_count
    }

    /// `i` is 0-based (line 1 of the Mushaf is `i == 0`).
    pub fn line(&self, i: u8) -> Result<LineRec, PackError> {
        if i >= self.line_count {
            return Err(PackError::OutOfRange);
        }
        LineRec::parse(&self.data[PAGE_HEADER_SIZE + i as usize * LINE_REC_SIZE..])
    }

    pub fn lines(&self) -> impl Iterator<Item = LineRec> + '_ {
        (0..self.line_count).filter_map(move |i| self.line(i).ok())
    }

    fn glyph_base(&self) -> usize {
        PAGE_HEADER_SIZE + self.line_count as usize * LINE_REC_SIZE
    }

    pub fn glyph(&self, i: u16) -> Result<GlyphRec, PackError> {
        if i >= self.glyph_count {
            return Err(PackError::OutOfRange);
        }
        GlyphRec::parse(&self.data[self.glyph_base() + i as usize * GLYPH_REC_SIZE..])
    }

    /// Glyphs of a line, in logical (reading) order.
    pub fn line_glyphs(&self, line: &LineRec) -> impl Iterator<Item = GlyphRec> + '_ {
        let start = line.glyph_start;
        let end = start.saturating_add(line.glyph_count).min(self.glyph_count);
        (start..end).filter_map(move |i| self.glyph(i).ok())
    }
}

// ---------------------------------------------------------------------------
// Reader: one ayah record from ayahs.bin
// ---------------------------------------------------------------------------

/// Zero-copy view over one Mode-B ayah record (the bytes at `AyahIdx::loc`).
#[derive(Clone, Copy)]
pub struct AyahData<'a> {
    data: &'a [u8],
    glyph_count: u16,
    advance: i32,
}

impl<'a> AyahData<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, PackError> {
        if data.len() < AYAH_HEADER_SIZE {
            return Err(PackError::TooShort);
        }
        let glyph_count = u16_at(data, 0);
        let advance = i32_at(data, 4);
        if data.len() < AYAH_HEADER_SIZE + glyph_count as usize * GLYPH_REC_SIZE {
            return Err(PackError::TooShort);
        }
        Ok(AyahData { data, glyph_count, advance })
    }
    pub fn glyph_count(&self) -> u16 {
        self.glyph_count
    }
    /// Total advance of the whole ayah in HAFS font units.
    pub fn advance(&self) -> i32 {
        self.advance
    }
    pub fn glyph(&self, i: u16) -> Result<GlyphRec, PackError> {
        if i >= self.glyph_count {
            return Err(PackError::OutOfRange);
        }
        GlyphRec::parse(&self.data[AYAH_HEADER_SIZE + i as usize * GLYPH_REC_SIZE..])
    }
    /// Glyphs in logical (reading) order.
    pub fn glyphs(&self) -> impl Iterator<Item = GlyphRec> + '_ {
        (0..self.glyph_count).filter_map(move |i| self.glyph(i).ok())
    }
}

// ---------------------------------------------------------------------------
// Writer (owned model → bytes). Needs only `alloc`.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct PageModel {
    pub page: u16,
    pub font_id: u16,
    /// See [`PageData::word_gap`].
    pub word_gap: u16,
    pub lines: Vec<LineRec>,
    pub glyphs: Vec<GlyphRec>,
}

impl PageModel {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            PAGE_HEADER_SIZE + self.lines.len() * LINE_REC_SIZE + self.glyphs.len() * GLYPH_REC_SIZE,
        );
        {
            let mut p = Put(&mut out);
            p.u16(self.page);
            p.u16(self.font_id);
            p.u8(self.lines.len() as u8);
            p.u8(0);
            p.u16(self.glyphs.len() as u16);
            p.u16(self.word_gap);
            p.zeros(6);
        }
        for l in &self.lines {
            l.write(&mut out);
        }
        for g in &self.glyphs {
            g.write(&mut out);
        }
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct AyahModel {
    pub surah: u8,
    pub ayah: u16,
    pub page: u16,
    pub glyphs: Vec<GlyphRec>,
}

impl AyahModel {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(AYAH_HEADER_SIZE + self.glyphs.len() * GLYPH_REC_SIZE);
        let advance: i32 = self.glyphs.iter().map(|g| g.x_advance as i32).sum();
        {
            let mut p = Put(&mut out);
            p.u16(self.glyphs.len() as u16);
            p.u16(0);
            p.i32(advance);
        }
        for g in &self.glyphs {
            g.write(&mut out);
        }
        out
    }
}

/// Complete in-memory pack, serialised by [`PackModel::serialize`].
#[derive(Debug, Clone, Default)]
pub struct PackModel {
    pub fonts: Vec<FontRec>,
    pub surahs: Vec<SurahRec>,
    pub juzs: Vec<JuzRec>,
    /// Pages present in this pack (any subset of 1..=604, any order).
    pub pages: Vec<PageModel>,
    /// Ayahs present in this pack, keyed by global 0-based index.
    pub ayahs: Vec<(u16, AyahModel)>,
}

pub struct PackBytes {
    pub idx: Vec<u8>,
    pub pages: Vec<u8>,
    pub ayahs: Vec<u8>,
}

impl PackModel {
    pub fn serialize(&self) -> PackBytes {
        // pages.bin
        let mut pages_bin = Vec::new();
        let mut page_locs = alloc::vec![Loc { offset: 0, len: 0 }; PAGE_COUNT as usize];
        for p in &self.pages {
            assert!((1..=PAGE_COUNT).contains(&p.page), "page {} out of range", p.page);
            let bytes = p.to_bytes();
            page_locs[p.page as usize - 1] = Loc { offset: pages_bin.len() as u32, len: bytes.len() as u32 };
            pages_bin.extend_from_slice(&bytes);
            while pages_bin.len() % 16 != 0 {
                pages_bin.push(0);
            }
        }
        // ayahs.bin
        let mut ayahs_bin = Vec::new();
        let mut ayah_idx = alloc::vec![
            AyahIdx { loc: Loc { offset: 0, len: 0 }, surah: 0, ayah: 0, page: 0 };
            AYAH_COUNT as usize
        ];
        for (i, a) in &self.ayahs {
            assert!(*i < AYAH_COUNT, "ayah index {i} out of range");
            let bytes = a.to_bytes();
            ayah_idx[*i as usize] = AyahIdx {
                loc: Loc { offset: ayahs_bin.len() as u32, len: bytes.len() as u32 },
                surah: a.surah,
                ayah: a.ayah,
                page: a.page,
            };
            ayahs_bin.extend_from_slice(&bytes);
            while ayahs_bin.len() % 16 != 0 {
                ayahs_bin.push(0);
            }
        }
        // pack.idx
        let fonts_off = HEADER_SIZE;
        let surahs_off = fonts_off + self.fonts.len() * FONT_REC_SIZE;
        let juzs_off = surahs_off + self.surahs.len() * SURAH_REC_SIZE;
        let pages_off = juzs_off + self.juzs.len() * JUZ_REC_SIZE;
        let ayahs_off = pages_off + page_locs.len() * PAGE_IDX_SIZE;
        let total = ayahs_off + ayah_idx.len() * AYAH_IDX_SIZE;
        let mut idx = Vec::with_capacity(total);
        {
            let mut p = Put(&mut idx);
            p.0.extend_from_slice(&MAGIC);
            p.u16(VERSION);
            p.u16(0);
            p.u16(PAGE_COUNT);
            p.u16(AYAH_COUNT);
            p.u16(self.surahs.len() as u16);
            p.u16(self.juzs.len() as u16);
            p.u16(self.fonts.len() as u16);
            p.u16(0);
            p.u32(fonts_off as u32);
            p.u32(surahs_off as u32);
            p.u32(juzs_off as u32);
            p.u32(pages_off as u32);
            p.u32(ayahs_off as u32);
            p.zeros(HEADER_SIZE - 40);
        }
        for f in &self.fonts {
            f.write(&mut idx);
        }
        for s in &self.surahs {
            s.write(&mut idx);
        }
        for j in &self.juzs {
            j.write(&mut idx);
        }
        for l in &page_locs {
            let mut p = Put(&mut idx);
            p.u32(l.offset);
            p.u32(l.len);
        }
        for a in &ayah_idx {
            a.write(&mut idx);
        }
        debug_assert_eq!(idx.len(), total);
        PackBytes { idx, pages: pages_bin, ayahs: ayahs_bin }
    }
}

/// Surah-name font convention (QUL `surah-name-v4.ttf`, the 1441H names):
/// surah `n`'s name is at codepoint `0xE000 + n`, e.g. surah 12 → U+E00C,
/// and the word سورة is at [`SURAH_WORD_CODEPOINT`].
pub fn surah_name_codepoint(surah: u16) -> u32 {
    0xE000 + surah as u32
}

/// The word سورة in the surah-names font; a header reads سورة + name.
pub const SURAH_WORD_CODEPOINT: u32 = 0xE000;

/// Ayahs per surah (Hafs count), surah 1 first.
pub const SURAH_AYAHS: [u16; SURAH_COUNT as usize] = [
    7, 286, 200, 176, 120, 165, 206, 75, 129, 109, 123, 111, 43, 52, 99, 128, 111, 110, 98, 135, 112, 78, 118, 64, 77, 227,
    93, 88, 69, 60, 34, 30, 73, 54, 45, 83, 182, 88, 75, 85, 54, 53, 89, 59, 37, 35, 38, 29, 18, 45, 60, 49, 62, 55, 78, 96,
    29, 22, 24, 13, 14, 11, 11, 18, 12, 12, 30, 52, 52, 44, 28, 28, 20, 56, 40, 31, 50, 40, 46, 42, 29, 19, 36, 25, 22, 17,
    19, 26, 30, 20, 15, 21, 11, 8, 8, 19, 5, 8, 8, 11, 11, 8, 3, 9, 5, 4, 7, 3, 6, 3, 5, 4, 5, 6,
];

/// Surah (1-based) and ayah number within it (1-based) of a global 0-based
/// ayah index, or `None` past the end.
pub fn ayah_number(index: u16) -> Option<(u16, u16)> {
    let mut first = 0u16;
    for (i, &n) in SURAH_AYAHS.iter().enumerate() {
        if index < first + n {
            return Some((i as u16 + 1, index - first + 1));
        }
        first += n;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let g = GlyphRec { font_id: 3, glyph_id: 77, x_advance: 1200, x_offset: -5, y_offset: 9, flags: GLYPH_WORD_START, ayah: 10, cluster: 2 };
        let page = PageModel {
            page: 3,
            font_id: 3,
            word_gap: 20,
            lines: alloc::vec![
                LineRec { kind: LineKind::Ayah, align: LineAlign::Justify, surah: 0, glyph_start: 0, glyph_count: 1, advance: 1200, font_id: 3 };
                15
            ],
            glyphs: alloc::vec![g],
        };
        let ayah = AyahModel { surah: 2, ayah: 5, page: 3, glyphs: alloc::vec![g, g] };
        let model = PackModel {
            fonts: alloc::vec![FontRec { id: 3, kind: FontKind::Page, units_per_em: 2500, ascender: 2809, descender: -1301, line_gap: 0, path: String::from("fonts/qpc_v4/p003.ttf") }],
            surahs: alloc::vec![SurahRec { id: 1, first_page: 1, last_page: 1, first_ayah: 0, ayah_count: 7, name_glyph: 5, bismillah_pre: false, name: String::from("Al-Fatihah") }],
            juzs: alloc::vec![JuzRec { id: 1, first_page: 1, first_ayah: 0 }],
            pages: alloc::vec![page],
            ayahs: alloc::vec![(11, ayah)],
        };
        let bytes = model.serialize();
        let idx = PackIndex::parse(&bytes.idx).unwrap();
        assert_eq!(idx.font_by_id(3).unwrap().path, "fonts/qpc_v4/p003.ttf");
        assert_eq!(idx.surah(1).unwrap().ayah_count, 7);
        assert_eq!(idx.surah(1).unwrap().name, "Al-Fatihah");
        assert_eq!(idx.juz(1).unwrap().first_page, 1);
        assert_eq!(idx.page_loc(1).unwrap().len, 0);
        let loc = idx.page_loc(3).unwrap();
        let pd = PageData::parse(&bytes.pages[loc.offset as usize..(loc.offset + loc.len) as usize]).unwrap();
        assert_eq!(pd.line_count(), 15);
        assert_eq!(pd.word_gap(), 20);
        let l0 = pd.line(0).unwrap();
        assert_eq!(pd.line_glyphs(&l0).next().unwrap(), g);
        let ai = idx.ayah_idx(11).unwrap();
        assert_eq!(ai.ayah, 5);
        let ad = AyahData::parse(&bytes.ayahs[ai.loc.offset as usize..(ai.loc.offset + ai.loc.len) as usize]).unwrap();
        assert_eq!(ad.glyph_count(), 2);
        assert_eq!(ad.advance(), 2400);
        assert_eq!(surah_name_codepoint(1), 0xE001);
        assert_eq!(surah_name_codepoint(12), 0xE00C);
        assert_eq!(surah_name_codepoint(114), 0xE072);
    }

    #[test]
    fn ayah_numbers() {
        assert_eq!(SURAH_AYAHS.iter().map(|&n| n as u32).sum::<u32>(), AYAH_COUNT as u32);
        assert_eq!(ayah_number(0), Some((1, 1)));
        assert_eq!(ayah_number(6), Some((1, 7)));
        assert_eq!(ayah_number(7), Some((2, 1)));
        assert_eq!(ayah_number(292), Some((2, 286)));
        assert_eq!(ayah_number(AYAH_COUNT - 1), Some((114, 6)));
        assert_eq!(ayah_number(AYAH_COUNT), None);
    }

    #[test]
    fn reads_version_2_packs() {
        let model = PackModel::default();
        let mut idx = model.serialize().idx;
        idx[4..6].copy_from_slice(&2u16.to_le_bytes());
        assert!(PackIndex::parse(&idx).is_ok());
        idx[4..6].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(PackIndex::parse(&idx).err(), Some(PackError::BadVersion(1)));
    }
}
