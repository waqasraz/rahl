//! Bounded font byte store: keeps the current page font and its neighbours
//! (plus the shared fonts) loaded, evicting the least recently used page
//! font. The loader is supplied by the platform (SD card, file system, …).

use alloc::vec::Vec;

use ttf_parser::Face;

use crate::fonts::{FontSource, Glyphs};

pub trait FontLoader {
    /// Read the whole font file for `font_id`, or `None` if unavailable.
    fn load(&mut self, font_id: u16) -> Option<Vec<u8>>;
}

struct Slot {
    id: u16,
    bytes: Vec<u8>,
    pinned: bool,
    last_used: u64,
}

pub struct FontStore {
    slots: Vec<Slot>,
    max_page_fonts: usize,
    clock: u64,
}

impl FontStore {
    /// `max_page_fonts`: how many unpinned (page) fonts to keep; 3 covers the
    /// current page and both neighbours, 4 also a page's companion font.
    pub fn new(max_page_fonts: usize) -> Self {
        FontStore { slots: Vec::new(), max_page_fonts, clock: 0 }
    }

    pub fn contains(&self, id: u16) -> bool {
        self.slots.iter().any(|s| s.id == id)
    }

    /// Make sure `id` is loaded. Shared fonts (`pinned`) are never evicted.
    pub fn ensure(&mut self, id: u16, pinned: bool, loader: &mut dyn FontLoader) -> bool {
        self.clock += 1;
        if let Some(s) = self.slots.iter_mut().find(|s| s.id == id) {
            s.last_used = self.clock;
            s.pinned |= pinned;
            return true;
        }
        let Some(bytes) = loader.load(id) else {
            return false;
        };
        if !pinned {
            while self.slots.iter().filter(|s| !s.pinned).count() >= self.max_page_fonts {
                let victim = self
                    .slots
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| !s.pinned)
                    .min_by_key(|(_, s)| s.last_used)
                    .map(|(i, _)| i)
                    .unwrap();
                self.slots.swap_remove(victim);
            }
        }
        self.slots.push(Slot { id, bytes, pinned, last_used: self.clock });
        true
    }

    /// Make sure page `p`'s font is loaded, and its companion font when the
    /// pack has one (see [`quran_pack::companion_font_id`]).
    pub fn ensure_page(&mut self, p: u16, loader: &mut dyn FontLoader) -> bool {
        let ok = self.ensure(p, false, loader);
        self.ensure(quran_pack::companion_font_id(p), false, loader);
        ok
    }

    pub fn loaded_ids(&self) -> impl Iterator<Item = u16> + '_ {
        self.slots.iter().map(|s| s.id)
    }

    /// Bytes held: (shared fonts, page fonts).
    pub fn resident_bytes(&self) -> (usize, usize) {
        let sum = |pinned: bool| self.slots.iter().filter(|s| s.pinned == pinned).map(|s| s.bytes.len()).sum();
        (sum(true), sum(false))
    }

    /// Parsed faces over the stored bytes (parsing is lazy and cheap).
    pub fn faces(&self) -> Faces<'_> {
        Faces { faces: self.slots.iter().filter_map(|s| Face::parse(&s.bytes, 0).ok().map(|f| (s.id, f))).collect() }
    }
}

pub struct Faces<'a> {
    faces: Vec<(u16, Face<'a>)>,
}

impl FontSource for Faces<'_> {
    fn face(&self, font_id: u16) -> Option<&dyn Glyphs> {
        self.faces.iter().find(|(id, _)| *id == font_id).map(|(_, f)| f as &dyn Glyphs)
    }
}
