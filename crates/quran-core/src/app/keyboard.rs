//! On-screen keyboard for a network name or password. Every printable ASCII
//! character is reachable (WPA passphrases are 8–63 of them). Keys are hit
//! by touch, or reached with a cursor that Next / Prev move along the rows
//! and Select presses, for a device that has buttons only.

use alloc::string::String;

use crate::canvas::Canvas;
use crate::uifont;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Shift,
    Delete,
    Symbols,
    Letters,
    Space,
    Show,
    Done,
}

/// What the text is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// A network name typed by hand (a hidden network).
    Ssid,
    /// The password of the named network.
    Password { ssid: String },
    /// The learner's name (Memorize).
    LearnerName,
    /// A reward's words (Memorize), earned at `at` parts memorized.
    Reward { at: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyboard {
    pub purpose: Purpose,
    pub text: String,
    /// 0 lower case, 1 upper case (for one letter), 2 symbols.
    pub layer: u8,
    /// Button cursor: row and key index in the row.
    pub row: u8,
    pub col: u8,
    /// Show the password as typed rather than as stars.
    pub show: bool,
    /// The buttons have been used: show the cursor.
    pub nav: bool,
}

/// What a key press did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The text or the keyboard changed: redraw.
    Changed,
    /// Done was pressed with this text.
    Done(String),
}

type Row = &'static [(Key, u8)];

const fn c(ch: char) -> (Key, u8) {
    (Key::Char(ch), 2)
}

/// Key widths in half-key units: a letter is 2, every row adds up to 20.
const LOWER: [Row; 5] = [
    &[c('1'), c('2'), c('3'), c('4'), c('5'), c('6'), c('7'), c('8'), c('9'), c('0')],
    &[c('q'), c('w'), c('e'), c('r'), c('t'), c('y'), c('u'), c('i'), c('o'), c('p')],
    &[c('a'), c('s'), c('d'), c('f'), c('g'), c('h'), c('j'), c('k'), c('l'), c('-')],
    &[(Key::Shift, 3), c('z'), c('x'), c('c'), c('v'), c('b'), c('n'), c('m'), (Key::Delete, 3)],
    &[(Key::Symbols, 4), (Key::Space, 8), (Key::Show, 4), (Key::Done, 4)],
];
const UPPER: [Row; 5] = [
    LOWER[0],
    &[c('Q'), c('W'), c('E'), c('R'), c('T'), c('Y'), c('U'), c('I'), c('O'), c('P')],
    &[c('A'), c('S'), c('D'), c('F'), c('G'), c('H'), c('J'), c('K'), c('L'), c('_')],
    &[(Key::Shift, 3), c('Z'), c('X'), c('C'), c('V'), c('B'), c('N'), c('M'), (Key::Delete, 3)],
    LOWER[4],
];
const SYMBOLS: [Row; 5] = [
    &[c('!'), c('@'), c('#'), c('$'), c('%'), c('^'), c('&'), c('*'), c('('), c(')')],
    &[c('-'), c('_'), c('='), c('+'), c('['), c(']'), c('{'), c('}'), c('\\'), c('|')],
    &[c(';'), c(':'), c('\''), c('"'), c(','), c('.'), c('<'), c('>'), c('/'), c('?')],
    &[(Key::Char('`'), 6), (Key::Char('~'), 6), (Key::Delete, 8)],
    &[(Key::Letters, 4), (Key::Space, 8), (Key::Show, 4), (Key::Done, 4)],
];

/// Where the keyboard is drawn: its box on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Keyboard {
    pub fn new(purpose: Purpose, text: String) -> Self {
        Keyboard { purpose, text, layer: 0, row: 1, col: 0, show: false, nav: false }
    }

    fn rows(&self) -> &'static [Row; 5] {
        match self.layer {
            1 => &UPPER,
            2 => &SYMBOLS,
            _ => &LOWER,
        }
    }

    fn max_len(&self) -> usize {
        match self.purpose {
            Purpose::Ssid => 32,
            Purpose::Password { .. } => 63,
            Purpose::LearnerName => 20,
            Purpose::Reward { .. } => 40,
        }
    }

    /// The key under the cursor.
    pub fn current(&self) -> Key {
        let rows = self.rows();
        let row = rows[(self.row as usize).min(4)];
        row[(self.col as usize).min(row.len() - 1)].0
    }

    pub fn press(&mut self, key: Key) -> Outcome {
        match key {
            Key::Char(ch) => {
                if self.text.len() < self.max_len() {
                    self.text.push(ch);
                }
                if self.layer == 1 {
                    self.layer = 0;
                }
            }
            Key::Space => {
                if self.text.len() < self.max_len() {
                    self.text.push(' ');
                }
            }
            Key::Shift => self.layer = if self.layer == 1 { 0 } else { 1 },
            Key::Symbols => self.layer = 2,
            Key::Letters => self.layer = 0,
            Key::Delete => {
                self.text.pop();
            }
            Key::Show => self.show = !self.show,
            Key::Done => {
                if !(self.purpose == Purpose::Ssid && self.text.is_empty()) {
                    return Outcome::Done(self.text.clone());
                }
            }
        }
        // The rows of the new layer may be shorter.
        let len = self.rows()[self.row as usize].len() as u8;
        self.col = self.col.min(len - 1);
        Outcome::Changed
    }

    /// Move the cursor one key along the rows (wrapping).
    pub fn step(&mut self, forward: bool) {
        let rows = self.rows();
        let len = rows[self.row as usize].len() as u8;
        if forward {
            if self.col + 1 < len {
                self.col += 1;
            } else {
                self.row = (self.row + 1) % 5;
                self.col = 0;
            }
        } else if self.col > 0 {
            self.col -= 1;
        } else {
            self.row = (self.row + 4) % 5;
            self.col = rows[self.row as usize].len() as u8 - 1;
        }
    }

    /// Move the cursor a row up or down, to the key whose centre is
    /// nearest the current one's.
    pub fn row_step(&mut self, down: bool) {
        let rows = self.rows();
        // Doubled half-key units, so centres are whole numbers.
        let centre = |row: Row, i: usize| row.iter().take(i).map(|k| 2 * k.1 as i32).sum::<i32>() + row[i].1 as i32;
        let mid = centre(rows[self.row as usize], self.col as usize);
        self.row = if down { (self.row + 1) % 5 } else { (self.row + 4) % 5 };
        let to = rows[self.row as usize];
        // A tie goes to the key on the right.
        self.col = (0..to.len()).min_by_key(|&i| ((centre(to, i) - mid).abs(), core::cmp::Reverse(i))).unwrap_or(0) as u8;
    }

    /// The key at (`x`, `y`) inside `area`, if any.
    pub fn key_at(&self, area: Area, x: i32, y: i32) -> Option<(u8, u8, Key)> {
        if x < area.x || y < area.y || x >= area.x + area.w || y >= area.y + area.h {
            return None;
        }
        let r = ((y - area.y) * 5 / area.h).clamp(0, 4) as usize;
        let row = self.rows()[r];
        let unit = area.w as f32 / 20.0;
        let mut x0 = area.x as f32;
        for (i, &(k, w)) in row.iter().enumerate() {
            let x1 = x0 + w as f32 * unit;
            if (x as f32) < x1 {
                return Some((r as u8, i as u8, k));
            }
            x0 = x1;
        }
        None
    }

    fn label(&self, key: Key) -> String {
        let mut s = String::new();
        match key {
            Key::Char(ch) => s.push(ch),
            Key::Shift => s.push_str(if self.layer == 1 { "SHIFT" } else { "Shift" }),
            Key::Delete => s.push_str("Del"),
            Key::Symbols => s.push_str("#+="),
            Key::Letters => s.push_str("abc"),
            Key::Space => s.push_str("space"),
            Key::Show => s.push_str(if self.show { "Hide" } else { "Show" }),
            Key::Done => s.push_str(match self.purpose {
                Purpose::Ssid => "Next",
                Purpose::Password { .. } => "Join",
                Purpose::LearnerName | Purpose::Reward { .. } => "Save",
            }),
        }
        s
    }

    /// Characters typed so far.
    pub fn text_len(&self) -> usize {
        self.text.chars().count()
    }

    /// The text as shown: stars for a hidden password, the tail when it
    /// is longer than `max_chars`.
    pub fn shown_text(&self, max_chars: usize) -> String {
        let hidden = matches!(self.purpose, Purpose::Password { .. }) && !self.show;
        let s: String = if hidden { self.text.chars().map(|_| '*').collect() } else { self.text.clone() };
        let n = s.chars().count();
        if n <= max_chars {
            s
        } else {
            let mut t = String::from("<");
            t.extend(s.chars().skip(n - max_chars + 1));
            t
        }
    }

    /// Draw the keys into `area`; `cursor` marks the button cursor.
    pub fn draw(&self, canvas: &mut Canvas, area: Area, cursor: bool) {
        let kh = area.h / 5;
        let unit = area.w as f32 / 20.0;
        for (r, row) in self.rows().iter().enumerate() {
            let y = area.y + r as i32 * kh;
            let mut x0 = area.x as f32;
            for (i, &(k, w)) in row.iter().enumerate() {
                let x1 = x0 + w as f32 * unit;
                let (kx, kw) = (x0 as i32 + 2, (x1 - x0) as i32 - 4);
                let (ky, kh2) = (y + 3, kh - 6);
                let on = cursor && r == self.row as usize && i == self.col as usize;
                let lit = (k == Key::Shift && self.layer == 1) || (k == Key::Show && self.show);
                if on {
                    canvas.fill_rect(kx, ky, kw, kh2, 255);
                } else {
                    canvas.stroke_rounded_rect(kx, ky, kw, kh2, 6, if lit { 3 } else { 1 }, 255);
                }
                let label = self.label(k);
                let zoom = if label.chars().count() == 1 { 3 } else { 2 };
                let ty = ky + kh2 / 2 - (7 * zoom as i32) / 2;
                uifont::draw_text_centered(canvas, &label, kx + kw / 2, ty, zoom, if on { 0 } else { 255 });
                x0 = x1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pw() -> Keyboard {
        Keyboard::new(Purpose::Password { ssid: "Home".into() }, String::new())
    }

    #[test]
    fn every_printable_ascii_character_is_reachable() {
        let mut have = alloc::vec::Vec::new();
        for rows in [&LOWER, &UPPER, &SYMBOLS] {
            for row in rows.iter() {
                assert_eq!(row.iter().map(|k| k.1 as u32).sum::<u32>(), 20, "rows fill the width");
                for &(k, _) in row.iter() {
                    if let Key::Char(ch) = k {
                        have.push(ch);
                    }
                }
            }
        }
        for ch in (33u8..127).map(|b| b as char) {
            assert!(have.contains(&ch), "{ch:?} cannot be typed");
        }
    }

    #[test]
    fn typing() {
        let mut k = pw();
        k.press(Key::Shift);
        k.press(Key::Char('A'));
        assert_eq!(k.layer, 0, "shift is for one letter");
        k.press(Key::Char('b'));
        k.press(Key::Space);
        k.press(Key::Symbols);
        k.press(Key::Char('!'));
        k.press(Key::Delete);
        assert_eq!(k.text, "Ab ");
        assert_eq!(k.shown_text(10), "***");
        k.press(Key::Show);
        assert_eq!(k.shown_text(10), "Ab ");
        assert_eq!(k.press(Key::Done), Outcome::Done("Ab ".into()));
        let mut s = Keyboard::new(Purpose::Ssid, String::new());
        assert_eq!(s.press(Key::Done), Outcome::Changed, "an empty network name is not done");
        for _ in 0..100 {
            s.press(Key::Char('x'));
        }
        assert_eq!(s.text.len(), 32);
        assert_eq!(s.shown_text(10), "<xxxxxxxxx");
    }

    #[test]
    fn cursor_walks_every_key_and_back() {
        let mut k = pw();
        k.row = 0;
        k.col = 0;
        let mut seen = 0;
        loop {
            k.step(true);
            seen += 1;
            if (k.row, k.col) == (0, 0) {
                break;
            }
            assert!(seen < 100);
        }
        assert_eq!(seen, LOWER.iter().map(|r| r.len()).sum::<usize>());
        k.step(false);
        assert_eq!((k.row, k.col), (4, 3));
        // Down from the middle of the letters lands near the middle below.
        k.row = 1;
        k.col = 5;
        k.row_step(true);
        assert_eq!((k.row, k.current()), (2, Key::Char('h')));
        k.row_step(true);
        assert_eq!(k.current(), Key::Char('b'));
        k.col = 3;
        k.row_step(true);
        assert_eq!(k.current(), Key::Space, "down from c");
        k.row_step(false);
        assert_eq!(k.current(), Key::Char('c'), "and back up");
    }

    #[test]
    fn taps_hit_keys() {
        let k = pw();
        let area = Area { x: 0, y: 400, w: 480, h: 350 };
        assert_eq!(k.key_at(area, 5, 410).map(|t| t.2), Some(Key::Char('1')));
        assert_eq!(k.key_at(area, 475, 410).map(|t| t.2), Some(Key::Char('0')));
        assert_eq!(k.key_at(area, 10, 400 + 3 * 70 + 5).map(|t| t.2), Some(Key::Shift));
        assert_eq!(k.key_at(area, 240, 745).map(|t| t.2), Some(Key::Space));
        assert_eq!(k.key_at(area, 470, 745).map(|t| t.2), Some(Key::Done));
        assert_eq!(k.key_at(area, 240, 399), None);
    }
}
