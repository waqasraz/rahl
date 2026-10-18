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

impl ToneCurve {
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
