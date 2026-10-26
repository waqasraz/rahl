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
}

impl Default for ToneCurve {
    fn default() -> Self {
        ToneCurve { gamma: 0.8, contrast: 1.0 }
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
    /// Dark plus a half-pixel dilation of every stroke.
    Bold,
}

impl ToneCurve {
    /// The curve to use for a given ink setting, derived from the base
    /// (device) curve.
    pub fn with_ink(self, ink: Ink) -> ToneCurve {
        match ink {
            Ink::Normal => self,
            Ink::Dark => ToneCurve { gamma: self.gamma * 0.7, contrast: self.contrast * 1.25 },
            Ink::Bold => ToneCurve { gamma: self.gamma * 0.6, contrast: self.contrast * 1.4 },
        }
    }

    /// Build a 256-entry lookup from coverage to ink amount (0..=255).
    pub fn lut(&self) -> [u8; 256] {
        let mut lut = [0u8; 256];
        for (i, v) in lut.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            let ink = powf(c, self.gamma) * self.contrast;
            *v = (ink.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
        lut
    }
}

/// Quantize to `levels` gray levels (2, 4, 16 or 256); returns luminance bytes.
pub fn to_gray(canvas: &Canvas, curve: &ToneCurve, levels: u16) -> Vec<u8> {
    let lut = curve.lut();
    let levels = levels.clamp(2, 256) as u32;
    let step = 255.0 / (levels - 1) as f32;
    canvas
        .data
        .iter()
        .map(|&c| {
            let lum = 255 - lut[c as usize] as u32;
            let q = ((lum as f32 / step) + 0.5) as u32;
            (q.min(levels - 1) as f32 * step + 0.5) as u8
        })
        .collect()
}

/// Coverage → luminance for a screen: ink weight, then 16-level gray or a
/// 1-bit threshold. `Ink::Bold` dilates the canvas in place first.
pub fn finish(canvas: &mut Canvas, base: &ToneCurve, ink: Ink, onebit: bool, threshold: u8) -> Vec<u8> {
    if ink == Ink::Bold {
        canvas.embolden();
    }
    let curve = base.with_ink(ink);
    if onebit {
        to_1bit(canvas, &curve, threshold)
    } else {
        to_gray(canvas, &curve, 16)
    }
}

/// 1-bit threshold path (no dithering on text). `threshold` is the minimum
/// ink amount (after the tone curve) that becomes black; 0..=255.
pub fn to_1bit(canvas: &Canvas, curve: &ToneCurve, threshold: u8) -> Vec<u8> {
    let lut = curve.lut();
    canvas.data.iter().map(|&c| if lut[c as usize] >= threshold { 0 } else { 255 }).collect()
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

/// Build the base + mask planes from coverage.
pub fn to_planes(canvas: &Canvas, curve: &ToneCurve, bands: &ToneBands) -> Planes {
    let lut = bands.lut(curve);
    let (w, h) = (canvas.width, canvas.height);
    let stride = w.div_ceil(8);
    let mut base = alloc::vec![0u8; stride * h];
    let mut lsb = alloc::vec![0u8; stride * h];
    let mut msb = alloc::vec![0u8; stride * h];
    for y in 0..h {
        let row = &canvas.data[y * w..(y + 1) * w];
        for (x, &c) in row.iter().enumerate() {
            let i = y * stride + x / 8;
            let m = 0x80 >> (x % 8);
            match lut[c as usize] {
                0 => base[i] |= m,
                1 => msb[i] |= m,
                2 => {
                    msb[i] |= m;
                    lsb[i] |= m;
                }
                _ => {}
            }
        }
    }
    Planes { width: w, height: h, base, lsb, msb }
}

/// Preview luminance for each tone. The real panel's gray levels are not
/// measured yet; evenly spaced is the starting guess.
pub const TONE_LUM: [u8; 4] = [255, 170, 85, 0];

/// Tones → luminance for display on a normal screen.
pub fn tones_to_lum(tones: &[Tone]) -> Vec<u8> {
    tones.iter().map(|&t| TONE_LUM[t.min(3) as usize]).collect()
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

    const LINEAR: ToneCurve = ToneCurve { gamma: 1.0, contrast: 1.0 };

    fn canvas(vals: &[u8], w: usize) -> Canvas {
        Canvas { width: w, height: vals.len() / w, data: vals.to_vec() }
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
