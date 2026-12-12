//! Coverage → panel format.
//!
//! Output pixels are luminance: 0 = black ink, 255 = white paper.

use alloc::vec::Vec;

use crate::canvas::Canvas;

/// Tunable tone curve applied to coverage before quantization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneCurve {
    /// Gamma applied to coverage (values < 1.0 darken thin strokes).
    pub gamma: f32,
    /// Coverage multiplier applied after gamma (≥ 1.0 thickens strokes).
    pub contrast: f32,
    /// Dark mode: the ink comes out reversed, light text on a black page
    /// (the curve still shapes the strokes as it does on paper).
    pub dark: bool,
}

impl Default for ToneCurve {
    fn default() -> Self {
        ToneCurve { gamma: 0.8, contrast: 1.0, dark: false }
    }
}

/// User-facing stroke weight. E-ink panels, Pearl especially, show the
/// anti-aliased edge of a stroke as a visibly lighter gray, so a page that
/// is correct on an LCD reads as thin on paper-like contrast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Normal,
    /// Steeper tone curve: edge pixels darken, stems stay the same width.
    Dark,
    /// Dark's curve plus text glyphs thickened by about 0.6 px a side,
    /// leaving gaps up to two pixels (harakat, small loops) open.
    Bold,
}

impl Ink {
    /// Coverage that shows, under this setting's curve, the ink `normal`
    /// shows under [`Ink::Normal`] (both from the default curve). Marks drawn
    /// lighter than the text on purpose (the header frame and ayah rings at
    /// `CHROME_INK`) are dimmed before the curve, so without this the steeper
    /// Dark and Bold curves would turn them black.
    pub fn chrome(self, normal: u8) -> u8 {
        if self == Ink::Normal {
            return normal;
        }
        let base = ToneCurve::default();
        let want = base.lut()[normal as usize];
        let lut = base.with_ink(self).lut();
        (0..=255u8).find(|&c| lut[c as usize] >= want).unwrap_or(normal)
    }
}

impl ToneCurve {
    /// This curve with dark mode on or off.
    pub fn with_dark(self, dark: bool) -> ToneCurve {
        ToneCurve { dark, ..self }
    }

    /// The curve to use for a given ink setting, derived from the base
    /// (device) curve.
    pub fn with_ink(self, ink: Ink) -> ToneCurve {
        match ink {
            Ink::Normal => self,
            // Bold's extra weight comes from thicker glyphs, not the curve.
            Ink::Dark | Ink::Bold => ToneCurve { gamma: self.gamma * 0.7, contrast: self.contrast * 1.25, dark: self.dark },
        }
    }

    /// Build a 256-entry lookup from coverage to ink amount (0..=255).
    pub fn lut(&self) -> [u8; 256] {
        let mut lut = [0u8; 256];
        for (i, v) in lut.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            let ink = powf(c, self.gamma) * self.contrast;
            *v = (ink.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            if self.dark {
                *v = 255 - *v;
            }
        }
        lut
    }
}

/// Coverage → luminance quantized to `levels` gray levels (2, 4, 16 or
/// 256), one entry per coverage value: the table [`to_gray`] maps pixels
/// through.
pub fn gray_lut(curve: &ToneCurve, levels: u16) -> [u8; 256] {
    let ink = curve.lut();
    let levels = levels.clamp(2, 256) as u32;
    let step = 255.0 / (levels - 1) as f32;
    let mut lut = [0u8; 256];
    for (v, &i) in lut.iter_mut().zip(ink.iter()) {
        let lum = 255 - i as u32;
        let q = ((lum as f32 / step) + 0.5) as u32;
        *v = (q.min(levels - 1) as f32 * step + 0.5) as u8;
    }
    lut
}

/// Quantize to `levels` gray levels (2, 4, 16 or 256); returns luminance bytes.
pub fn to_gray(canvas: &Canvas, curve: &ToneCurve, levels: u16) -> Vec<u8> {
    map_lut(canvas, &gray_lut(curve, levels))
}

/// Every pixel of `canvas` through `lut` (coverage → luminance).
pub fn map_lut(canvas: &Canvas, lut: &[u8; 256]) -> Vec<u8> {
    canvas.data.iter().map(|&c| lut[c as usize]).collect()
}

/// The table [`finish`] maps pixels through: the ink setting's curve, then
/// 16-level gray or the 1-bit threshold.
pub fn finish_lut(base: &ToneCurve, ink: Ink, onebit: bool, threshold: u8) -> [u8; 256] {
    let curve = base.with_ink(ink);
    if onebit {
        onebit_lut(&curve, threshold)
    } else {
        gray_lut(&curve, 16)
    }
}

/// Coverage → luminance for a screen: ink weight, then 16-level gray or a
/// 1-bit threshold. (`Ink::Bold`'s thicker strokes come from the glyph
/// cache, [`crate::GlyphCache::set_bold`].)
pub fn finish(canvas: &Canvas, base: &ToneCurve, ink: Ink, onebit: bool, threshold: u8) -> Vec<u8> {
    map_lut(canvas, &finish_lut(base, ink, onebit, threshold))
}

/// [`finish_lut`] kept from frame to frame: built again only when the
/// settings it was built for change.
#[derive(Debug, Clone, Default)]
pub struct FinishLut {
    built: Option<(FinishSettings, [u8; 256])>,
}

type FinishSettings = (ToneCurve, Ink, bool, u8);

impl FinishLut {
    /// The table for these settings (see [`finish_lut`]).
    pub fn get(&mut self, base: &ToneCurve, ink: Ink, onebit: bool, threshold: u8) -> &[u8; 256] {
        let settings = (*base, ink, onebit, threshold);
        if self.built.as_ref().is_none_or(|(s, _)| *s != settings) {
            self.built = Some((settings, finish_lut(base, ink, onebit, threshold)));
        }
        &self.built.as_ref().expect("built above").1
    }
}

/// 1-bit threshold path (no dithering on text). `threshold` is the minimum
/// ink amount (after the tone curve) that becomes black; 0..=255.
pub fn to_1bit(canvas: &Canvas, curve: &ToneCurve, threshold: u8) -> Vec<u8> {
    map_lut(canvas, &onebit_lut(curve, threshold))
}

/// Coverage → black or white: ink from `threshold` up is a stroke. Dark
/// mode thresholds the light ink and then swaps black and white, so a
/// stroke keeps the same pixels on either page.
fn onebit_lut(curve: &ToneCurve, threshold: u8) -> [u8; 256] {
    let ink = curve.with_dark(false).lut();
    let (stroke, paper) = if curve.dark { (255, 0) } else { (0, 255) };
    let mut lut = [0u8; 256];
    for (v, &i) in lut.iter_mut().zip(ink.iter()) {
        *v = if i >= threshold { stroke } else { paper };
    }
    lut
}

/// Pack a luminance buffer (0/255 per pixel) into 1 bpp rows, MSB first,
/// 1 = white as most e-paper controllers expect.
pub fn pack_1bpp(lum: &[u8], width: usize, height: usize) -> Vec<u8> {
    let stride = width.div_ceil(8);
    let mut out = alloc::vec![0u8; stride * height];
    for y in 0..height {
        for x in 0..width {
            if lum[y * width + x] >= 128 {
                out[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    out
}

/// Rows `rows` of a 1 bpp frame (1 = white, rows MSB first, as
/// [`pack_1bpp`]) straight from coverage through `lum`, a coverage →
/// luminance table such as [`finish_lut`]'s: a pixel is white at 128 and
/// up. `out` holds the whole frame and starts zeroed; called band by band
/// it builds what `pack_1bpp` of the mapped canvas would.
pub fn pack_lut_rows(canvas: &Canvas, lum: &[u8; 256], out: &mut [u8], rows: core::ops::Range<usize>) {
    let w = canvas.width;
    let stride = w.div_ceil(8);
    for y in rows {
        let src = &canvas.data[y * w..(y + 1) * w];
        let dst = &mut out[y * stride..(y + 1) * stride];
        for (x, &c) in src.iter().enumerate() {
            if lum[c as usize] >= 128 {
                dst[x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 4-tone panel output (Xteink X4 family; see docs/eink-antialiasing.md).
//
// The panel shows white, light gray, dark gray and black. A page goes out in
// two passes: a B/W base (every inked pixel black), then a gray pass that
// lightens the edge pixels named by two mask planes.
// ---------------------------------------------------------------------------

/// Ink tone per pixel: 0 = white, 1 = light gray, 2 = dark gray, 3 = black.
pub type Tone = u8;

/// Where each tone starts, as ink amount after the tone curve (0..=255).
/// A pixel is `light` from `edges[0]`, `dark` from `edges[1]`, `black` from
/// `edges[2]`. CrossPoint uses 25 / 50 / 75 % coverage with no curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToneBands {
    pub edges: [u8; 3],
}

impl Default for ToneBands {
    fn default() -> Self {
        ToneBands::from_gray_start(64)
    }
}

impl ToneBands {
    /// One-knob tuning: gray starts at `light`; the dark and black edges
    /// split the rest evenly (64 gives 64 / 128 / 192).
    pub fn from_gray_start(light: u8) -> Self {
        let l = light.clamp(1, 252) as u16;
        let step = (256 - l) / 3;
        ToneBands { edges: [l as u8, (l + step) as u8, (l + 2 * step) as u8] }
    }

    /// 256-entry lookup from coverage to tone, with `curve` applied first.
    pub fn lut(&self, curve: &ToneCurve) -> [Tone; 256] {
        let ink = curve.lut();
        let mut lut = [0u8; 256];
        for (t, &i) in lut.iter_mut().zip(ink.iter()) {
            *t = self.edges.iter().filter(|&&e| i >= e).count() as u8;
        }
        lut
    }
}

/// Quantize coverage to 4 tones.
pub fn to_tones(canvas: &Canvas, curve: &ToneCurve, bands: &ToneBands) -> Vec<Tone> {
    let lut = bands.lut(curve);
    canvas.data.iter().map(|&c| lut[c as usize]).collect()
}

/// The three buffers the panel driver takes, each 1 bpp, rows MSB first.
///
/// - `base`: B/W page, 1 = white (same layout as [`pack_1bpp`]). Any tone
///   above white is black here, so the base inks exactly where the gray
///   pass will later draw.
/// - `lsb` / `msb`: gray masks in the overlay encoding CrossPoint's SDK
///   uses: dark = (1, 1), light = (0, 1), plain B/W = (0, 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planes {
    pub width: usize,
    pub height: usize,
    pub base: Vec<u8>,
    pub lsb: Vec<u8>,
    pub msb: Vec<u8>,
}

impl Planes {
    pub fn stride(&self) -> usize {
        self.width.div_ceil(8)
    }

    /// True when the page has no gray pixels (the gray pass can be skipped).
    pub fn is_bw(&self) -> bool {
        self.msb.iter().all(|&b| b == 0)
    }

    #[inline]
    fn bit(buf: &[u8], stride: usize, x: usize, y: usize) -> bool {
        buf[y * stride + x / 8] & (0x80 >> (x % 8)) != 0
    }

    /// Decode back to tones (what the panel shows after both passes).
    pub fn tones(&self) -> Vec<Tone> {
        let stride = self.stride();
        let mut out = Vec::with_capacity(self.width * self.height);
        for y in 0..self.height {
            for x in 0..self.width {
                let white = Self::bit(&self.base, stride, x, y);
                let lsb = Self::bit(&self.lsb, stride, x, y);
                let msb = Self::bit(&self.msb, stride, x, y);
                out.push(match (white, msb, lsb) {
                    (true, _, _) => 0,
                    (false, true, false) => 1,
                    (false, true, true) => 2,
                    (false, false, _) => 3,
                });
            }
        }
        out
    }

    /// Luminance of the B/W base alone (what shows between the two passes).
    pub fn base_lum(&self) -> Vec<u8> {
        let stride = self.stride();
        let mut out = Vec::with_capacity(self.width * self.height);
        for y in 0..self.height {
            for x in 0..self.width {
                out.push(if Self::bit(&self.base, stride, x, y) { 255 } else { 0 });
            }
        }
        out
    }
}

impl Planes {
    /// An all-white page (padding bits past `width` stay 0).
    fn white(width: usize, height: usize) -> Planes {
        let stride = width.div_ceil(8);
        let mut base = alloc::vec![0xFFu8; stride * height];
        if !width.is_multiple_of(8) {
            let tail = 0xFFu8 << (8 - width % 8);
            for row in base.chunks_mut(stride) {
                row[stride - 1] = tail;
            }
        }
        Planes { width, height, base, lsb: alloc::vec![0u8; stride * height], msb: alloc::vec![0u8; stride * height] }
    }

    /// Planes showing `tones` (one per pixel, row by row).
    pub fn from_tones(width: usize, height: usize, tones: &[Tone]) -> Planes {
        let mut p = Planes::white(width, height);
        for (i, &t) in tones.iter().enumerate().take(width * height) {
            p.set(i % width, i / width, t);
        }
        p
    }

    /// Give a pixel that is still white its tone.
    #[inline]
    fn set(&mut self, x: usize, y: usize, tone: Tone) {
        if tone == 0 {
            return;
        }
        let i = y * self.stride() + x / 8;
        let m = 0x80u8 >> (x % 8);
        self.base[i] &= !m;
        match tone {
            1 => self.msb[i] |= m,
            2 => {
                self.msb[i] |= m;
                self.lsb[i] |= m;
            }
            _ => {}
        }
    }
}

/// Build the base + mask planes from coverage, each pixel by the band edges.
pub fn to_planes(canvas: &Canvas, curve: &ToneCurve, bands: &ToneBands) -> Planes {
    planes_by(canvas, curve, bands, &GrayLevels::default(), ToneMethod::Bands)
}

// ---------------------------------------------------------------------------
// Error diffusion (the X4 default).
//
// A thin stem that leans (an alif, the lam of lam-alif) crosses the pixel
// grid as it goes down: some rows land on one pixel, others straddle two.
// With fixed band edges the first become one black pixel and the second a
// pair of grays, so every few rows the stem jumps between a thin black
// segment and a wider gray one, and reads as striped. Diffusing the rounding
// error into the neighbouring ink pixels keeps the stem's weight even along
// its length (see docs/eink-antialiasing.md for the measurements).
// ---------------------------------------------------------------------------

/// How dark the panel's two grays look, as ink 0..=255 (0 = paper,
/// 255 = black), measured with the gray test screen (`Screen::GrayTest`).
/// Error diffusion rounds against these, so the closer they are to the
/// panel's real grays, the more even stroke weight comes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrayLevels {
    pub light: u8,
    pub dark: u8,
}

impl Default for GrayLevels {
    /// Measured on the X4 Pro (2026-11-03, photo of the gray test, corrected
    /// for uneven light): light gray ≈ 81 % ink, dark ≈ 93 %. Both sit close
    /// to black; the evenly spaced guess (33 / 67 %) drew text edges 20–30 %
    /// heavier than the coverage asked for.
    fn default() -> Self {
        GrayLevels::from_percent(81, 93)
    }
}

impl GrayLevels {
    /// From the percentages the gray test reads off (ink, 0..=100). Kept
    /// strictly between paper and black, light below dark.
    pub fn from_percent(light: u32, dark: u32) -> Self {
        let pct = |p: u32| (p.min(100) * 255 / 100) as u8;
        let light = pct(light).clamp(20, 230);
        let dark = pct(dark).clamp(light + 10, 250);
        GrayLevels { light, dark }
    }

    /// Ink each tone shows.
    pub fn ink(&self) -> [i32; 4] {
        [0, self.light as i32, self.dark as i32, 255]
    }

    /// Luminance each tone shows (for previews).
    pub fn lum(&self) -> [u8; 4] {
        [255, 255 - self.light, 255 - self.dark, 0]
    }
}

/// How coverage becomes the four tones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToneMethod {
    /// Each pixel on its own, by the edges of [`ToneBands`] (CrossPoint's way).
    Bands,
    /// Error diffusion inside the ink ([`diffuse_tones`]).
    #[default]
    Diffuse,
}

/// Most error, in ink units, a pixel takes from its neighbours: a tenth of
/// full ink. That breaks up the steps of a leaning stem, and is too little
/// to turn a flat dark-gray mark (the ayah rings and header frame at
/// `CHROME_INK`) black anywhere.
const DIFFUSE_CLAMP: i32 = 26;

/// Error diffusion's fixed point: 16 steps per ink unit.
const F: i32 = 16;

/// Floyd–Steinberg over the ink after `curve`, serpentine. Each ink pixel
/// takes the tone nearest its ink plus the (clamped) error it was given and
/// passes its own error on to the ink pixels among its four forward
/// neighbours, weighted 7 / 3 / 5 / 1 and shared out among those alone, so
/// no ink leaks onto the paper around a glyph. Paper pixels are skipped
/// (white). Tones show the ink in `levels`.
///
/// The error still owed to the rows ahead is all the state there is, so a
/// frame can be diffused a band of rows at a time ([`Diffusion::rows`]).
struct Diffusion {
    /// Coverage → ink after the curve.
    ink: [u8; 256],
    /// Ink each tone shows, and the midpoints between them (fixed point).
    tone_ink: [i32; 4],
    mid: [i32; 3],
    /// The tone of an empty pixel (white, or black in dark mode).
    paper: Tone,
    /// Error waiting for each pixel of the next row to do, and of the one
    /// after it.
    cur: Vec<i32>,
    next: Vec<i32>,
    /// The next row to do.
    y: usize,
}

impl Diffusion {
    fn new(width: usize, curve: &ToneCurve, levels: &GrayLevels) -> Self {
        let tone_ink = levels.ink();
        let mid = [(tone_ink[0] + tone_ink[1]) * F / 2, (tone_ink[1] + tone_ink[2]) * F / 2, (tone_ink[2] + tone_ink[3]) * F / 2];
        let ink = curve.lut();
        let paper = mid.iter().filter(|&&m| ink[0] as i32 * F >= m).count() as Tone;
        Diffusion { ink, paper, tone_ink, mid, cur: alloc::vec![0; width], next: alloc::vec![0; width], y: 0 }
    }

    /// Diffuse the rows from where the last call stopped up to `end`
    /// (exclusive), always of the same canvas. `put` gets every ink
    /// pixel's tone.
    fn rows(&mut self, canvas: &Canvas, end: usize, mut put: impl FnMut(usize, usize, Tone)) {
        let (w, h) = (canvas.width, canvas.height);
        let lim = DIFFUSE_CLAMP * F;
        let (ink, tone_ink, mid, paper) = (&self.ink, self.tone_ink, self.mid, self.paper);
        while self.y < end.min(h) {
            let y = self.y;
            let (cur, next) = (&mut self.cur, &mut self.next);
            let row = &canvas.data[y * w..(y + 1) * w];
            let below = if y + 1 < h { &canvas.data[(y + 1) * w..(y + 2) * w] } else { &[][..] };
            let rtl = y % 2 == 1;
            for n in 0..w {
                let x = if rtl { w - 1 - n } else { n };
                let c = row[x];
                if c == 0 {
                    if paper != 0 {
                        put(x, y, paper);
                    }
                    continue;
                }
                let v = ink[c as usize] as i32 * F + cur[x].clamp(-lim, lim);
                let tone = mid.iter().filter(|&&m| v >= m).count();
                put(x, y, tone as Tone);
                let e = v - tone_ink[tone] * F;
                if e == 0 {
                    continue;
                }
                let ahead = if rtl { x.checked_sub(1) } else { Some(x + 1).filter(|&a| a < w) };
                let behind = if rtl { Some(x + 1).filter(|&b| b < w) } else { x.checked_sub(1) };
                let inked_below = |i: Option<usize>| i.filter(|&i| !below.is_empty() && below[i] != 0);
                let right = ahead.filter(|&a| row[a] != 0);
                let targets = [(right, 7, false), (inked_below(behind), 3, true), (inked_below(Some(x)), 5, true), (inked_below(ahead), 1, true)];
                let total: i32 = targets.iter().filter(|t| t.0.is_some()).map(|t| t.1).sum();
                if total == 0 {
                    continue;
                }
                let mut rest = e;
                let mut last = None;
                for (i, wt, down) in targets {
                    if let Some(i) = i {
                        let share = e * wt / total;
                        rest -= share;
                        if down {
                            next[i] += share;
                        } else {
                            cur[i] += share;
                        }
                        last = Some((i, down));
                    }
                }
                // Integer rounding remainder: give it to the last target.
                match last {
                    Some((i, true)) => next[i] += rest,
                    Some((i, false)) => cur[i] += rest,
                    None => {}
                }
            }
            core::mem::swap(cur, next);
            next.iter_mut().for_each(|e| *e = 0);
            self.y += 1;
        }
    }
}

/// Quantize coverage to 4 tones by error diffusion ([`ToneMethod::Diffuse`]).
pub fn diffuse_tones(canvas: &Canvas, curve: &ToneCurve, levels: &GrayLevels) -> Vec<Tone> {
    let w = canvas.width;
    let mut tones = alloc::vec![0u8; w * canvas.height];
    Diffusion::new(w, curve, levels).rows(canvas, canvas.height, |x, y, t| tones[y * w + x] = t);
    tones
}

/// [`to_planes`] by error diffusion instead of fixed band edges.
pub fn diffuse_planes(canvas: &Canvas, curve: &ToneCurve, levels: &GrayLevels) -> Planes {
    planes_by(canvas, curve, &ToneBands::default(), levels, ToneMethod::Diffuse)
}

/// Planes for `method`; `bands` only matters for [`ToneMethod::Bands`],
/// `levels` only for [`ToneMethod::Diffuse`].
pub fn planes_by(canvas: &Canvas, curve: &ToneCurve, bands: &ToneBands, levels: &GrayLevels, method: ToneMethod) -> Planes {
    let mut job = PlanesJob::new(canvas.width, canvas.height, curve, bands, levels, method);
    job.rows(canvas, canvas.height);
    job.into_planes()
}

/// [`planes_by`] a band of rows at a time: idle work (a frontend preparing
/// the next page's frame) converts between other work and can stop after
/// any band. Rows go in order, all from the same canvas.
pub struct PlanesJob {
    planes: Planes,
    /// Rows converted so far.
    row: usize,
    how: How,
}

enum How {
    /// Each pixel on its own: coverage → tone.
    Bands([Tone; 256]),
    Diffuse(Diffusion),
}

impl PlanesJob {
    /// Planes for a `width`×`height` canvas, by `method` (see [`planes_by`]).
    pub fn new(width: usize, height: usize, curve: &ToneCurve, bands: &ToneBands, levels: &GrayLevels, method: ToneMethod) -> Self {
        let how = match method {
            ToneMethod::Bands => How::Bands(bands.lut(curve)),
            ToneMethod::Diffuse => How::Diffuse(Diffusion::new(width, curve, levels)),
        };
        PlanesJob { planes: Planes::white(width, height), row: 0, how }
    }

    /// Convert the next `rows` rows of `canvas`. True once every row is done.
    pub fn rows(&mut self, canvas: &Canvas, rows: usize) -> bool {
        let (start, end) = (self.row, (self.row + rows).min(self.planes.height));
        let w = self.planes.width;
        let p = &mut self.planes;
        match &mut self.how {
            How::Bands(lut) => {
                for y in start..end {
                    let row = &canvas.data[y * w..(y + 1) * w];
                    for (x, &c) in row.iter().enumerate() {
                        let t = lut[c as usize];
                        if t != 0 {
                            p.set(x, y, t);
                        }
                    }
                }
            }
            How::Diffuse(d) => d.rows(canvas, end, |x, y, t| p.set(x, y, t)),
        }
        self.row = end;
        self.done()
    }

    /// Every row converted.
    pub fn done(&self) -> bool {
        self.row >= self.planes.height
    }

    /// The planes (complete once [`done`](Self::done)).
    pub fn into_planes(self) -> Planes {
        self.planes
    }
}

/// Planes for a screen drawn in exact tones (the gray test): coverage 0,
/// [`RAW_LIGHT`], [`RAW_DARK`] and 255 become white, light, dark and black,
/// with no tone curve or diffusion in between.
pub fn raw_planes(canvas: &Canvas) -> Planes {
    to_planes(canvas, &ToneCurve { gamma: 1.0, contrast: 1.0, dark: false }, &ToneBands::default())
}

/// Coverage that [`raw_planes`] shows as light gray.
pub const RAW_LIGHT: u8 = 96;
/// Coverage that [`raw_planes`] shows as dark gray.
pub const RAW_DARK: u8 = 160;

/// Preview luminance for each tone with the default (measured) levels.
pub const TONE_LUM: [u8; 4] = [255, 49, 18, 0];

/// Tones → luminance for display on a normal screen.
pub fn tones_to_lum(tones: &[Tone], levels: &GrayLevels) -> Vec<u8> {
    let lum = levels.lum();
    tones.iter().map(|&t| lum[t.min(3) as usize]).collect()
}

#[inline]
fn powf(x: f32, p: f32) -> f32 {
    #[cfg(feature = "std")]
    {
        x.powf(p)
    }
    #[cfg(not(feature = "std"))]
    {
        libm::powf(x, p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINEAR: ToneCurve = ToneCurve { gamma: 1.0, contrast: 1.0, dark: false };
    /// Evenly spaced grays (the guess before the panel was measured).
    const EVEN: GrayLevels = GrayLevels { light: 85, dark: 170 };

    fn canvas(vals: &[u8], w: usize) -> Canvas {
        Canvas { width: w, height: vals.len() / w, data: vals.to_vec(), top: 0, left: 0, cols: 0 }
    }

    #[test]
    fn default_bands_match_crosspoint() {
        assert_eq!(ToneBands::default().edges, [64, 128, 192]);
        let lut = ToneBands::default().lut(&LINEAR);
        assert_eq!([lut[0], lut[63], lut[64], lut[127], lut[128], lut[191], lut[192], lut[255]], [0, 0, 1, 1, 2, 2, 3, 3]);
    }

    #[test]
    fn gray_start_keeps_edges_increasing() {
        for l in 0..=255u8 {
            let e = ToneBands::from_gray_start(l).edges;
            assert!(e[0] < e[1] && e[1] < e[2], "{l}: {e:?}");
        }
    }

    #[test]
    fn planes_round_trip_and_base_covers_gray() {
        // 11 px wide so the last byte of each row is partial.
        let vals: Vec<u8> = (0..22).map(|i| (i * 12) as u8).collect();
        let c = canvas(&vals, 11);
        let bands = ToneBands::default();
        let p = to_planes(&c, &LINEAR, &bands);
        assert_eq!(p.tones(), to_tones(&c, &LINEAR, &bands));
        for (t, b) in p.tones().iter().zip(p.base_lum()) {
            assert_eq!(*t == 0, b == 255, "base must ink every non-white tone");
        }
    }

    /// A stem 1.1 px wide that drifts one pixel every `rows` rows (16×16
    /// supersampled coverage). On the X4 an alif drifts about one pixel in
    /// twelve rows, the lam of lam-alif one in five.
    fn leaning_stem(w: usize, h: usize, rows: f32) -> Canvas {
        let mut c = Canvas::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let mut n = 0u32;
                for sy in 0..16 {
                    for sx in 0..16 {
                        let py = y as f32 + (sy as f32 + 0.5) / 16.0;
                        let px = x as f32 + (sx as f32 + 0.5) / 16.0;
                        if (px - (3.0 + py / rows)).abs() <= 0.55 {
                            n += 1;
                        }
                    }
                }
                c.data[y * w + x] = (n * 255 / 256) as u8;
            }
        }
        c
    }

    /// Ink each row shows, over three rows (roughly what the eye averages).
    fn row_weights(tones: &[Tone], w: usize) -> Vec<i32> {
        let rows: Vec<i32> = tones.chunks(w).map(|r| r.iter().map(|&t| GrayLevels::default().ink()[t as usize]).sum()).collect();
        rows.windows(3).map(|r| r.iter().sum()).collect()
    }

    /// Mean squared deviation from the mean.
    fn variance(v: &[i32]) -> i64 {
        let n = v.len() as i64;
        let mean = v.iter().map(|&x| x as i64).sum::<i64>() / n;
        v.iter().map(|&x| (x as i64 - mean).pow(2)).sum::<i64>() / n
    }

    #[test]
    fn diffusion_keeps_a_leaning_stem_even() {
        let (w, h) = (16, 120);
        let curve = ToneCurve::default();
        // Diffused weight variance at most num/den of the banded one: the
        // alif's slant gains most, the steeper lam must not get worse.
        for (rows, num, den) in [(12.0, 2, 3), (5.0, 1, 1)] {
            let c = leaning_stem(w, h, rows);
            let bands = row_weights(&to_tones(&c, &curve, &ToneBands::default()), w);
            let diffused = row_weights(&diffuse_tones(&c, &curve, &GrayLevels::default()), w);
            // Skip the ends, where the error has not settled.
            let (b, d) = (variance(&bands[2..h - 12]), variance(&diffused[2..h - 12]));
            assert!(d * den <= b * num, "1 px per {rows} rows: weight variance {d} diffused, {b} banded");
        }
    }

    #[test]
    fn diffusion_leaves_paper_white_and_keeps_the_ink() {
        // A soft ramp with holes: every fifth pixel is paper.
        let (w, h) = (40, 40);
        let mut c = Canvas::new(w, h);
        for (i, p) in c.data.iter_mut().enumerate() {
            let (x, y) = (i % w, i / w);
            *p = if (x + 3 * y) % 5 == 0 { 0 } else { ((x * 255) / (w - 1)) as u8 };
        }
        let curve = ToneCurve::default();
        let tones = diffuse_tones(&c, &curve, &EVEN);
        let lut = curve.lut();
        let mut want = 0i64;
        let mut got = 0i64;
        for (&cov, &t) in c.data.iter().zip(&tones) {
            if cov == 0 {
                assert_eq!(t, 0, "ink on paper");
            }
            want += lut[cov as usize] as i64;
            got += EVEN.ink()[t as usize] as i64;
        }
        assert!((got - want).abs() * 50 <= want, "shown ink {got}, wanted {want}");
    }

    #[test]
    fn diffusion_keeps_flat_chrome_gray_and_solid_ink_black() {
        let (w, h) = (30, 30);
        let curve = ToneCurve::default();
        let mut c = Canvas::new(w, h);
        c.data.iter_mut().for_each(|p| *p = crate::layout::CHROME_INK);
        assert!(diffuse_tones(&c, &curve, &EVEN).iter().all(|&t| t == 2), "a dark-gray mark gained another tone");
        // At the measured levels it is the (solid) light gray.
        assert!(diffuse_tones(&c, &curve, &GrayLevels::default()).iter().all(|&t| t == 1), "chrome is not solid light gray");
        c.data.iter_mut().for_each(|p| *p = 255);
        assert!(diffuse_tones(&c, &curve, &GrayLevels::default()).iter().all(|&t| t == 3));
    }

    #[test]
    fn chrome_stays_dark_gray_under_every_ink_setting() {
        let chrome = crate::layout::CHROME_INK;
        let base = ToneCurve::default();
        for ink in [Ink::Normal, Ink::Dark, Ink::Bold] {
            let curve = base.with_ink(ink);
            let mut c = Canvas::new(30, 30);
            c.data.iter_mut().for_each(|p| *p = ink.chrome(chrome));
            assert!(to_tones(&c, &curve, &ToneBands::default()).iter().all(|&t| t == 2), "{ink:?}: banded chrome is not dark gray");
            assert!(diffuse_tones(&c, &curve, &EVEN).iter().all(|&t| t == 2), "{ink:?}: diffused chrome is not dark gray");
            assert!(diffuse_tones(&c, &curve, &GrayLevels::default()).iter().all(|&t| t == 1), "{ink:?}: chrome is not solid light gray at the measured levels");
        }
        assert_eq!(Ink::Normal.chrome(chrome), chrome);
        assert!(Ink::Bold.chrome(chrome) == Ink::Dark.chrome(chrome) && Ink::Dark.chrome(chrome) < chrome);
    }

    #[test]
    fn gray_levels_from_the_test_percentages() {
        assert_eq!(GrayLevels::from_percent(33, 67), GrayLevels { light: 84, dark: 170 });
        assert_eq!(GrayLevels::default(), GrayLevels { light: 206, dark: 237 });
        // Out of range or crossed readings stay usable.
        let g = GrayLevels::from_percent(90, 10);
        assert!(g.light < g.dark && g.dark < 255 && g.light > 0, "{g:?}");
        assert_eq!(GrayLevels::default().lum(), TONE_LUM);
    }

    #[test]
    fn diffusion_rounds_against_the_measured_grays() {
        // A flat patch with exactly the measured light gray's ink comes out
        // all light gray; against the evenly spaced guess it is a mix.
        let levels = GrayLevels { light: 140, dark: 200 };
        let mut c = Canvas::new(20, 20);
        c.data.iter_mut().for_each(|p| *p = 140);
        assert!(diffuse_tones(&c, &LINEAR, &levels).iter().all(|&t| t == 1));
        assert!(diffuse_tones(&c, &LINEAR, &EVEN).iter().any(|&t| t != 1));
    }

    #[test]
    fn raw_planes_show_the_test_tones() {
        let c = canvas(&[0, RAW_LIGHT, RAW_DARK, 255], 4);
        assert_eq!(raw_planes(&c).tones(), [0, 1, 2, 3]);
    }

    #[test]
    fn diffused_planes_match_the_tones() {
        // 11 px wide so the last byte of each row is partial.
        let c = leaning_stem(11, 30, 5.0);
        let curve = ToneCurve::default();
        let p = diffuse_planes(&c, &curve, &GrayLevels::default());
        assert_eq!(p.tones(), diffuse_tones(&c, &curve, &GrayLevels::default()));
        for (t, b) in p.tones().iter().zip(p.base_lum()) {
            assert_eq!(*t == 0, b == 255, "base must ink every non-white tone");
        }
        // Padding bits past the width stay clear, as in to_planes.
        let banded = to_planes(&c, &curve, &ToneBands::default());
        for y in 0..30 {
            assert_eq!(p.base[y * 2 + 1] & 0x1F, 0);
            assert_eq!(banded.base[y * 2 + 1] & 0x1F, 0);
        }
        assert_eq!(planes_by(&c, &curve, &ToneBands::default(), &GrayLevels::default(), ToneMethod::Bands), banded);
        assert_eq!(planes_by(&c, &curve, &ToneBands::default(), &GrayLevels::default(), ToneMethod::Diffuse), p);
    }

    /// Curves the tables are checked under: the base, the ink settings'
    /// steeper ones, and some a rahl.cfg could ask for.
    fn curves() -> Vec<ToneCurve> {
        let base = ToneCurve::default();
        let mut v = alloc::vec![base, LINEAR, base.with_ink(Ink::Dark), base.with_ink(Ink::Bold)];
        for (gamma, contrast) in [(0.5, 1.0), (1.7, 0.8), (0.8, 1.3), (1.0, 2.0)] {
            v.push(ToneCurve { gamma, contrast, dark: false });
        }
        v
    }

    /// Every coverage value once, then a few again (any width will do).
    fn all_values() -> Canvas {
        let vals: Vec<u8> = (0..=255u8).chain([0, 255, 128, 1, 254, 64, 191]).collect();
        canvas(&vals, 37)
    }

    /// Dark mode reverses the ink after the curve: an empty canvas is a
    /// black page, full ink is white, on every path.
    #[test]
    fn dark_mode_turns_the_page_black_and_the_ink_white() {
        let dark = ToneCurve::default().with_dark(true);
        let (lut, light) = (dark.lut(), ToneCurve::default().lut());
        assert!((0..256).all(|c| lut[c] == 255 - light[c]));
        assert_eq!(dark.with_ink(Ink::Bold).dark, true, "the ink weight keeps dark mode");
        let mut canvas = Canvas::new(8, 4);
        canvas.data[9] = 255;
        assert_eq!(finish(&canvas, &dark, Ink::Normal, false, 0)[..2], [0, 0]);
        assert_eq!(finish(&canvas, &dark, Ink::Normal, false, 0)[9], 255);
        assert_eq!(finish(&canvas, &dark, Ink::Normal, true, 128)[9], 255);
        // In 1-bit the same pixels are strokes on either page.
        for threshold in [1, 110, 128, 200] {
            let (d, l) = (finish_lut(&dark, Ink::Normal, true, threshold), finish_lut(&ToneCurve::default(), Ink::Normal, true, threshold));
            assert!((0..256).all(|c| d[c] == 255 - l[c]), "threshold {threshold}");
            let all: Canvas = Canvas { data: (0..=255).collect(), ..Canvas::new(256, 1) };
            let (d, l) = (to_1bit(&all, &dark, threshold), to_1bit(&all, &ToneCurve::default(), threshold));
            assert!(d.iter().zip(&l).all(|(a, b)| *a == 255 - b), "to_1bit, threshold {threshold}");
        }
        for method in [ToneMethod::Bands, ToneMethod::Diffuse] {
            let tones = planes_by(&canvas, &dark, &ToneBands::default(), &GrayLevels::default(), method).tones();
            assert_eq!((tones[0], tones[9]), (3, 0), "{method:?}");
        }
    }

    #[test]
    fn gray_lut_matches_the_per_pixel_formula() {
        for curve in curves() {
            let ink = curve.lut();
            for levels in [0u16, 1, 2, 3, 4, 16, 255, 256, 300] {
                let lut = gray_lut(&curve, levels);
                let n = levels.clamp(2, 256) as u32;
                let step = 255.0 / (n - 1) as f32;
                for c in 0..256 {
                    // to_gray's arithmetic before the table.
                    let lum = 255 - ink[c] as u32;
                    let q = ((lum as f32 / step) + 0.5) as u32;
                    let want = (q.min(n - 1) as f32 * step + 0.5) as u8;
                    assert_eq!(lut[c], want, "{curve:?}, {levels} levels, coverage {c}");
                }
            }
        }
    }

    #[test]
    fn finish_maps_through_its_table_as_before() {
        let c = all_values();
        for curve in curves() {
            for ink in [Ink::Normal, Ink::Dark, Ink::Bold] {
                let gray = to_gray(&c, &curve.with_ink(ink), 16);
                assert_eq!(finish(&c, &curve, ink, false, 110), gray);
                for threshold in [0, 1, 110, 128, 255] {
                    assert_eq!(finish(&c, &curve, ink, true, threshold), to_1bit(&c, &curve.with_ink(ink), threshold));
                }
            }
        }
    }

    #[test]
    fn finish_lut_is_built_again_only_for_new_settings() {
        let mut kept = FinishLut::default();
        let base = ToneCurve::default();
        let first = *kept.get(&base, Ink::Dark, false, 110);
        assert_eq!(first, finish_lut(&base, Ink::Dark, false, 110));
        assert_eq!(*kept.get(&base, Ink::Dark, false, 110), first);
        // Each setting changes the table it gives.
        assert_eq!(*kept.get(&base, Ink::Normal, false, 110), finish_lut(&base, Ink::Normal, false, 110));
        assert_eq!(*kept.get(&base, Ink::Normal, true, 110), finish_lut(&base, Ink::Normal, true, 110));
        assert_eq!(*kept.get(&base, Ink::Normal, true, 90), finish_lut(&base, Ink::Normal, true, 90));
        assert_eq!(*kept.get(&LINEAR, Ink::Normal, true, 90), finish_lut(&LINEAR, Ink::Normal, true, 90));
        assert_eq!(*kept.get(&base, Ink::Dark, false, 110), first);
    }

    #[test]
    fn planes_in_bands_match_planes_at_once() {
        // 11 px wide so the last byte of each row is partial.
        let stem = leaning_stem(11, 40, 5.0);
        let ramp = {
            let (w, h) = (23, 17);
            let mut c = Canvas::new(w, h);
            for (i, p) in c.data.iter_mut().enumerate() {
                let (x, y) = (i % w, i / w);
                *p = if (x * 7 + y * 3) % 6 == 0 { 0 } else { ((x * 255 / (w - 1) + y * 13) % 256) as u8 };
            }
            c
        };
        let (bands, levels) = (ToneBands::default(), GrayLevels::default());
        for c in [stem, ramp, all_values()] {
            for curve in [ToneCurve::default(), LINEAR, ToneCurve::default().with_ink(Ink::Dark)] {
                for method in [ToneMethod::Bands, ToneMethod::Diffuse] {
                    let whole = planes_by(&c, &curve, &bands, &levels, method);
                    for band in [1, 2, 7, 16, c.height] {
                        let mut job = PlanesJob::new(c.width, c.height, &curve, &bands, &levels, method);
                        let mut calls = 0;
                        while !job.rows(&c, band) {
                            calls += 1;
                            assert!(!job.done());
                        }
                        assert_eq!(calls + 1, c.height.div_ceil(band), "{method:?}, bands of {band}");
                        assert!(job.done() && job.rows(&c, band), "done stays done");
                        assert_eq!(job.into_planes(), whole, "{method:?} in bands of {band}");
                    }
                }
            }
        }
    }

    #[test]
    fn packed_rows_match_pack_1bpp() {
        let c = leaning_stem(11, 30, 12.0);
        let base = ToneCurve::default();
        for threshold in [1, 110, 200] {
            let lum = finish_lut(&base, Ink::Normal, true, threshold);
            let want = pack_1bpp(&to_1bit(&c, &base, threshold), c.width, c.height);
            let mut out = alloc::vec![0u8; want.len()];
            for y in (0..c.height).step_by(4) {
                pack_lut_rows(&c, &lum, &mut out, y..(y + 4).min(c.height));
            }
            assert_eq!(out, want, "threshold {threshold}");
        }
    }

    #[test]
    fn overlay_encoding() {
        let c = canvas(&[0, 100, 150, 255], 4);
        let p = to_planes(&c, &LINEAR, &ToneBands::default());
        // white, light, dark, black
        assert_eq!(p.base[0] >> 4, 0b1000);
        assert_eq!(p.msb[0] >> 4, 0b0110);
        assert_eq!(p.lsb[0] >> 4, 0b0010);
        assert!(!p.is_bw());
        assert!(to_planes(&canvas(&[0, 255], 2), &LINEAR, &ToneBands::default()).is_bw());
    }
}
