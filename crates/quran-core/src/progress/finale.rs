//! The khatam ending: a short animation when the last page of a khatam is
//! read, then an ayah of the Quran and a hadith, each picked at random.
//!
//! The animation is a geometric medallion that draws itself in a few frames
//! (e-ink refreshes are slow, so a handful of frames, not a film). Every
//! khatam gets its own: a seed picks the symmetry (5 to 16 fold), the star
//! at its heart, four to six rings of motifs (star polygons, petals,
//! interlaced polygons, scallops, rays, dots, diamonds), the order the rings
//! come in (outwards, inwards, all at once), how each comes in (swept round,
//! spun into place, bloomed outwards, scattered), its turn on the screen,
//! and a few stars around it. The animated frames are black lines only, so
//! the panel can show them with fast refreshes; the last frame adds the gray
//! fills and comes with a full refresh.
//!
//! Under the medallion: the ayah in the Mushaf's HAFS type, reflowed from
//! its `ayahs.bin` record (the frontend reads it, see `App::wanted_ayah`),
//! with its reference; then a hadith in English ([`HADITH_EN`]).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use quran_pack::{GlyphRec, PackIndex, AYAH_HEADER_SIZE, FONT_ID_HAFS, GLYPH_REC_SIZE};

use crate::cache::GlyphCache;
use crate::canvas::Canvas;
use crate::fonts::FontSource;
use crate::reflow::{reflow, ReflowConfig};
use crate::uifont;
use crate::vector::{self, Mode, Path};

pub use super::hadith_en::{HadithEn, HADITH_EN};

const TAU: f32 = core::f32::consts::TAU;
const PI: f32 = core::f32::consts::PI;

const BLACK: u8 = 255;
const DARK: u8 = 170;
const LIGHT: u8 = 70;

/// Frames of the medallion drawing itself (steps `0..MEDALLION`).
pub const MEDALLION: u8 = 6;
/// The step the ayah comes in at.
pub const AYAH_STEP: u8 = MEDALLION;
/// The finished screen: the hadith, the gray fills, a full refresh.
pub const FINAL: u8 = MEDALLION + 1;
/// Pause between frames, after the panel has shown the last one.
pub const FRAME_MS: u32 = 220;

/// Ayahs short enough for the space under the medallion, in glyphs of their
/// `ayahs.bin` record (marks and the ayah's number included).
const AYAH_GLYPHS: core::ops::RangeInclusive<usize> = 14..=120;

// ------------------------------------------------------------------ random

/// A small, fast generator (SplitMix32): the same seed draws the same
/// ending, which keeps every frame of one ending consistent.
#[derive(Debug, Clone, Copy)]
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        Rng(seed)
    }
    pub fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9);
        let mut z = self.0;
        z = (z ^ (z >> 16)).wrapping_mul(0x85EB_CA6B);
        z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
        z ^ (z >> 16)
    }
    /// 0..n (n > 0).
    pub fn below(&mut self, n: u32) -> u32 {
        ((self.next() as u64 * n as u64) >> 32) as u32
    }
    /// 0.0..1.0
    pub fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / (1u32 << 24) as f32
    }
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
    pub fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len() as u32) as usize]
    }
}

/// Mix `parts` into a seed (each part changes every bit).
pub fn mix(parts: &[u32]) -> u32 {
    let mut h = 0x811C_9DC5u32;
    for &p in parts {
        h = Rng::new(h ^ p).next();
    }
    h
}

/// The hadith of the ending seeded `seed`.
pub fn hadith(seed: u32) -> &'static HadithEn {
    let mut r = Rng::new(seed ^ 0x4A1D_7E55);
    &HADITH_EN[r.below(HADITH_EN.len() as u32) as usize]
}

/// The ayah (global 0-based index) of the ending seeded `seed`: drawn at
/// random over the whole Quran, again until one fits the screen; after
/// 200 misses, the first that fits from the last draw on. `None` when no
/// ayah of the pack fits (the ending shows none).
pub fn ayah(seed: u32, idx: &PackIndex<'_>) -> Option<u16> {
    let mut r = Rng::new(seed ^ 0xA7A4_0001);
    let n = idx.ayah_count();
    if n == 0 {
        return None;
    }
    let fits = |a: u16| {
        idx.ayah_idx(a).is_ok_and(|rec| AYAH_GLYPHS.contains(&((rec.loc.len as usize).saturating_sub(AYAH_HEADER_SIZE) / GLYPH_REC_SIZE)))
    };
    let mut a = 0;
    for _ in 0..200 {
        a = r.below(n as u32) as u16;
        if fits(a) {
            return Some(a);
        }
    }
    (0..n).map(|i| ((a as u32 + i as u32) % n as u32) as u16).find(|&a| fits(a))
}

// --------------------------------------------------------------- the art

/// What one ring of the medallion is made of.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Motif {
    /// The star polygon {n/k} on the ring's outer edge.
    Polygram { k: u32 },
    /// A star of n points, tips on the outer edge, notches at `inner`.
    Star { inner: f32 },
    /// n lens-shaped petals spanning the ring, `fat` wide.
    Petals { fat: f32 },
    /// Two n-gons, one turned half a step: an interlaced band.
    Interlace,
    /// n half circles bulging outwards between the points.
    Scallops,
    /// `mult`·n rays across the ring.
    Rays { mult: u32 },
    /// `mult`·n dots on the ring's middle.
    Dots { mult: u32 },
    /// n small diamonds on the ring's middle.
    Diamonds,
    /// A circle at the outer edge, doubled when `double`.
    Ring { double: bool },
}

impl Motif {
    /// How many elements it is drawn in (what a sweep reveals one by one).
    fn count(self, n: u32) -> u32 {
        match self {
            Motif::Rays { mult } | Motif::Dots { mult } => n * mult,
            _ => n,
        }
    }
}

/// How a ring comes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reveal {
    /// Element by element, round the circle.
    Sweep,
    /// Whole, turning into place.
    Spin,
    /// Whole, growing out from the centre.
    Bloom,
    /// Element by element, in a random order.
    Scatter,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Layer {
    motif: Motif,
    /// Inner and outer radius, as shares of the medallion's.
    r0: f32,
    r1: f32,
    /// When it starts coming in, and how long it takes (of the drawing's 0..1).
    start: f32,
    dur: f32,
    /// Spin direction (+1 / -1).
    dir: f32,
    /// Seed of its scatter order.
    salt: u32,
    /// Its gray fill on the finished screen (0 for none).
    fill: u8,
}

/// Everything one ending's medallion is, drawn from its seed.
#[derive(Debug, Clone, PartialEq)]
pub struct Art {
    /// Fold of the symmetry.
    n: u32,
    /// Turn of the whole, radians.
    rot: f32,
    reveal: Reveal,
    layers: Vec<Layer>,
    /// The heart: a star {n/k} filled, at this share of the radius.
    heart_k: u32,
    heart_r: f32,
    /// Stars around the medallion: angle, distance (shares of the radius),
    /// size (share), the frame each appears at.
    sparkles: Vec<(f32, f32, f32, u8)>,
}

impl Art {
    pub fn new(seed: u32) -> Art {
        let mut r = Rng::new(seed);
        let n = r.pick(&[5u32, 6, 7, 8, 8, 9, 10, 10, 12, 12, 16]);
        let max_k = (n - 1) / 2;
        let rot = r.unit() * TAU / n as f32;
        let reveal = r.pick(&[Reveal::Sweep, Reveal::Spin, Reveal::Bloom, Reveal::Scatter]);
        let count = 4 + r.below(3) as usize;
        let heart_r = r.range(0.17, 0.26);
        let heart_k = 2 + r.below(max_k.max(2) - 1).min(max_k.saturating_sub(2));
        // Ring edges from the heart out, uneven.
        let mut edges = Vec::with_capacity(count + 1);
        let mut acc = 0.0;
        let weights: Vec<f32> = (0..count).map(|_| r.range(0.7, 1.4)).collect();
        let total: f32 = weights.iter().sum();
        edges.push(heart_r + 0.03);
        for w in &weights {
            acc += w / total;
            edges.push(heart_r + 0.03 + (1.0 - heart_r - 0.03) * acc);
        }
        // The order they come in.
        let order = r.below(3);
        let mut layers = Vec::with_capacity(count);
        let mut last: Option<u8> = None;
        for i in 0..count {
            let outermost = i + 1 == count;
            let motif = if outermost {
                r.pick(&[Motif::Ring { double: true }, Motif::Scallops, Motif::Ring { double: false }])
            } else {
                loop {
                    let kind = r.below(8) as u8;
                    if Some(kind) == last {
                        continue;
                    }
                    last = Some(kind);
                    break match kind {
                        0 => Motif::Polygram { k: 2 + r.below(max_k.max(2) - 1).min(max_k.saturating_sub(2)) },
                        1 => Motif::Star { inner: r.range(0.45, 0.75) },
                        2 => Motif::Petals { fat: r.range(0.25, 0.55) },
                        3 => Motif::Interlace,
                        4 => Motif::Scallops,
                        5 => Motif::Rays { mult: r.pick(&[1, 2, 3]) },
                        6 => Motif::Dots { mult: r.pick(&[1, 2, 3]) },
                        _ => Motif::Diamonds,
                    };
                }
            };
            let pos = i as f32 / count as f32;
            let (start, dur) = match order {
                // Outwards: each ring after the one inside it.
                0 => (pos * 0.62, 0.38),
                // Inwards: the frame first, then towards the heart.
                1 => ((1.0 - pos - 1.0 / count as f32) * 0.62, 0.38),
                // Together, each a little behind.
                _ => (pos * 0.15, 0.85),
            };
            let fill = match motif {
                Motif::Star { .. } | Motif::Petals { .. } => r.pick(&[LIGHT, DARK]),
                Motif::Diamonds | Motif::Interlace => r.pick(&[0, LIGHT]),
                _ => 0,
            };
            layers.push(Layer {
                motif,
                r0: edges[i],
                r1: edges[i + 1],
                start: start.max(0.0),
                dur,
                dir: if r.below(2) == 0 { 1.0 } else { -1.0 },
                salt: r.next(),
                fill,
            });
        }
        let sparkles = (0..6 + r.below(7))
            .map(|_| (r.unit() * TAU, r.range(1.13, 1.3), r.range(0.025, 0.055), 1 + r.below(MEDALLION as u32) as u8))
            .collect();
        Art { n, rot, reveal, layers, heart_k, heart_r, sparkles }
    }

    /// Draw the medallion at `(cx, cy)`, radius `rad`, as it is at `step`
    /// (`FINAL` or later: finished, with its grays).
    pub fn draw(&self, canvas: &mut Canvas, cx: f32, cy: f32, rad: f32, step: u8) {
        let finished = step >= FINAL;
        // How far the drawing is, 0..1, the first frame already showing some.
        let t = if step >= MEDALLION { 1.0 } else { (step as f32 + 1.0) / MEDALLION as f32 };
        let line = (rad / 95.0).clamp(1.2, 4.0);
        let n = self.n;
        if finished {
            // Gray fills under the lines.
            for l in &self.layers {
                if l.fill != 0 {
                    self.fill_layer(canvas, l, cx, cy, rad, l.fill);
                }
            }
        }
        // The heart, from the first frame.
        let hs = if t < 1.0 && self.reveal == Reveal::Bloom { 0.5 + 0.5 * ease(t * 2.0) } else { 1.0 };
        let pts = star_points(cx, cy, rad * self.heart_r * hs, rad * self.heart_r * hs * heart_inner(n, self.heart_k), n, self.rot);
        let mut heart = Path::new();
        heart.add_polygon(&pts);
        heart.fill(canvas, if finished { DARK } else { BLACK }, Mode::Over);
        if finished {
            outline(canvas, &pts, line);
            Path::circle(cx, cy, rad * self.heart_r * 0.28).fill(canvas, BLACK, Mode::Over);
        } else {
            Path::circle(cx, cy, rad * self.heart_r * 0.28).fill(canvas, 255, Mode::Erase);
        }
        for l in &self.layers {
            let lt = ((t - l.start) / l.dur).clamp(0.0, 1.0);
            if lt <= 0.0 {
                continue;
            }
            let (spin, scale) = match self.reveal {
                Reveal::Spin => (l.dir * (1.0 - ease(lt)) * TAU / n as f32 * 1.5, 1.0),
                Reveal::Bloom => (0.0, 0.35 + 0.65 * ease(lt)),
                _ => (0.0, 1.0),
            };
            let c = l.motif.count(n);
            let shown = |j: u32| match self.reveal {
                Reveal::Sweep => (j as f32 + 0.5) / c as f32 <= lt + 1e-4,
                Reveal::Scatter => Rng::new(l.salt ^ j.wrapping_mul(0x9E37_79B1)).unit() <= lt,
                _ => true,
            };
            let geo = Geo { cx, cy, r0: l.r0 * rad * scale, r1: l.r1 * rad * scale, rot: self.rot + spin, n, line };
            for j in 0..c {
                if shown(j) {
                    element(canvas, &geo, l.motif, j);
                }
            }
        }
        for &(a, d, s, at) in &self.sparkles {
            if step >= at {
                let (sn, cs) = libm::sincosf(a);
                let (x, y) = (cx + cs * d * rad, cy + sn * d * rad);
                vector::star8(x, y, s * rad, a).fill(canvas, if finished { DARK } else { BLACK }, Mode::Over);
            }
        }
    }

    /// A ring's gray fill (stars, petals, diamonds, the interlace's star).
    fn fill_layer(&self, canvas: &mut Canvas, l: &Layer, cx: f32, cy: f32, rad: f32, ink: u8) {
        let n = self.n;
        let (r0, r1) = (l.r0 * rad, l.r1 * rad);
        let mut p = Path::new();
        match l.motif {
            Motif::Star { inner } => {
                p.add_polygon(&star_points(cx, cy, r1, r1 * inner.max(r0 / r1), n, self.rot));
                p.add_circle(cx, cy, r0, true);
            }
            Motif::Petals { fat } => {
                for j in 0..n {
                    petal_path(&mut p, cx, cy, r0, r1, angle(self.rot, j, n), fat * PI / n as f32, false);
                }
            }
            Motif::Diamonds => {
                for j in 0..n {
                    p.add_polygon(&diamond(cx, cy, (r0 + r1) / 2.0, (r1 - r0) * 0.42, angle(self.rot, j, n), PI / n as f32 * 0.35));
                }
            }
            Motif::Interlace => {
                let a: Vec<(f32, f32)> = (0..n).map(|j| polar(cx, cy, r1, angle(self.rot, j, n))).collect();
                p.add_polygon(&a);
                p.add_circle(cx, cy, r0, true);
            }
            _ => return,
        }
        p.fill(canvas, ink, Mode::Over);
    }
}

/// A ring's place and the medallion's symmetry, for drawing its elements.
struct Geo {
    cx: f32,
    cy: f32,
    r0: f32,
    r1: f32,
    rot: f32,
    n: u32,
    line: f32,
}

/// Draw element `j` of `motif`.
fn element(canvas: &mut Canvas, g: &Geo, motif: Motif, j: u32) {
    let (cx, cy, n, w) = (g.cx, g.cy, g.n, g.line);
    let step = TAU / n as f32;
    let a = angle(g.rot, j, n);
    match motif {
        Motif::Polygram { k } => {
            // The chords dip to r1·cos(πk/n): no deeper than the ring's
            // inner edge (less of a star if need be), so rings keep apart.
            let k = (1..=k).rev().find(|&k| g.r1 * libm::cosf(PI * k as f32 / n as f32) >= g.r0 * 0.92).unwrap_or(1);
            let p0 = polar(cx, cy, g.r1, a);
            let p1 = polar(cx, cy, g.r1, a + step * k as f32);
            stroke(canvas, &[p0, p1], w);
        }
        Motif::Star { inner } => {
            let ri = g.r1 * inner.max(g.r0 / g.r1.max(1.0));
            let pts = [polar(cx, cy, ri, a - step / 2.0), polar(cx, cy, g.r1, a), polar(cx, cy, ri, a + step / 2.0)];
            stroke(canvas, &pts, w);
        }
        Motif::Petals { fat } => {
            // Outline: the petal with itself shrunk as a hole, so what is
            // inside (the finished screen's gray) stays.
            let mut p = Path::new();
            petal_path(&mut p, cx, cy, g.r0, g.r1, a, fat * PI / n as f32, false);
            let shrink = w * 1.2;
            petal_path(&mut p, cx, cy, g.r0 + shrink * 1.6, g.r1 - shrink * 1.6, a, (fat * PI / n as f32) * 0.62, true);
            p.fill(canvas, BLACK, Mode::Over);
        }
        Motif::Interlace => {
            let p0 = polar(cx, cy, g.r1, a);
            let p1 = polar(cx, cy, g.r1, a + step);
            stroke(canvas, &[p0, p1], w);
            let rb = g.r1 * libm::cosf(step / 2.0).max(0.5) * 0.98;
            let q0 = polar(cx, cy, rb.max(g.r0), a + step / 2.0);
            let q1 = polar(cx, cy, rb.max(g.r0), a + step * 1.5);
            stroke(canvas, &[q0, q1], w);
        }
        Motif::Scallops => {
            // A half circle on the chord between two points of the ring.
            let rm = (g.r0 + g.r1) / 2.0;
            let p0 = polar(cx, cy, rm, a);
            let p1 = polar(cx, cy, rm, a + step);
            let (mx, my) = ((p0.0 + p1.0) / 2.0, (p0.1 + p1.1) / 2.0);
            let half = libm::hypotf(p1.0 - p0.0, p1.1 - p0.1) / 2.0;
            let bulge = (g.r1 - rm).min(half);
            let mid = a + step / 2.0;
            let (sn, cs) = libm::sincosf(mid);
            let (tx, ty) = (-sn, cs);
            let pts: Vec<(f32, f32)> = (0..=12)
                .map(|i| {
                    let u = i as f32 / 12.0 * PI;
                    let (s, c) = libm::sincosf(u);
                    (mx - tx * half * c + cs * bulge * s, my - ty * half * c + sn * bulge * s)
                })
                .collect();
            stroke(canvas, &pts, w);
        }
        Motif::Rays { mult } => {
            let a = g.rot - PI / 2.0 + j as f32 * TAU / (n * mult) as f32;
            let len = if mult > 1 && j % mult != 0 { 0.55 } else { 1.0 };
            let p0 = polar(cx, cy, g.r0 + (g.r1 - g.r0) * 0.1, a);
            let p1 = polar(cx, cy, g.r0 + (g.r1 - g.r0) * (0.1 + 0.8 * len), a);
            stroke(canvas, &[p0, p1], w);
        }
        Motif::Dots { mult } => {
            let a = g.rot - PI / 2.0 + (j as f32 + 0.5) * TAU / (n * mult) as f32;
            let rm = (g.r0 + g.r1) / 2.0;
            let gap = TAU * rm / (n * mult) as f32;
            let d = ((g.r1 - g.r0) * 0.3).min(gap * 0.32).max(w);
            let (x, y) = polar(cx, cy, rm, a);
            Path::circle(x, y, d).fill(canvas, BLACK, Mode::Over);
        }
        Motif::Diamonds => {
            let pts = diamond(cx, cy, (g.r0 + g.r1) / 2.0, (g.r1 - g.r0) * 0.42, a, PI / n as f32 * 0.35);
            outline(canvas, &pts, w);
        }
        Motif::Ring { double } => {
            let pts: Vec<(f32, f32)> = (0..=8).map(|i| polar(cx, cy, g.r1, a + step * i as f32 / 8.0)).collect();
            stroke(canvas, &pts, w * 1.3);
            if double {
                let pts: Vec<(f32, f32)> = (0..=8).map(|i| polar(cx, cy, g.r1 - w * 3.5, a + step * i as f32 / 8.0)).collect();
                stroke(canvas, &pts, w * 0.8);
            }
        }
    }
}

fn angle(rot: f32, j: u32, n: u32) -> f32 {
    rot - PI / 2.0 + j as f32 * TAU / n as f32
}

fn polar(cx: f32, cy: f32, r: f32, a: f32) -> (f32, f32) {
    let (s, c) = libm::sincosf(a);
    (cx + r * c, cy + r * s)
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Points of a star: `n` tips at `r`, notches at `ri`.
fn star_points(cx: f32, cy: f32, r: f32, ri: f32, n: u32, rot: f32) -> Vec<(f32, f32)> {
    let step = TAU / n as f32;
    (0..2 * n).map(|i| polar(cx, cy, if i % 2 == 0 { r } else { ri }, rot - PI / 2.0 + i as f32 * step / 2.0)).collect()
}

/// The notch radius (share of the tip's) of the star polygon {n/k}.
fn heart_inner(n: u32, k: u32) -> f32 {
    let k = k.clamp(1, (n.max(3) - 1) / 2) as f32;
    let n = n as f32;
    (libm::cosf(PI * k / n) / libm::cosf(PI * (k - 1.0) / n)).clamp(0.3, 0.8)
}

/// A lens from radius `r0` to `r1` along angle `a`, `half` radians wide
/// at its middle; `reverse` winds it the other way (a hole).
#[allow(clippy::too_many_arguments)]
fn petal_path(p: &mut Path, cx: f32, cy: f32, r0: f32, r1: f32, a: f32, half: f32, reverse: bool) {
    let rm = (r0 + r1) / 2.0;
    let (x0, y0) = polar(cx, cy, r0, a);
    let (x1, y1) = polar(cx, cy, r1, a);
    let (lx, ly) = polar(cx, cy, rm / libm::cosf(half).max(0.3), a - half * 1.6);
    let (rx, ry) = polar(cx, cy, rm / libm::cosf(half).max(0.3), a + half * 1.6);
    let ((ax, ay), (bx, by)) = if reverse { ((rx, ry), (lx, ly)) } else { ((lx, ly), (rx, ry)) };
    p.move_to(x0, y0);
    p.quad_to(ax, ay, x1, y1);
    p.quad_to(bx, by, x0, y0);
    p.close();
}

fn diamond(cx: f32, cy: f32, rm: f32, half_len: f32, a: f32, half_w: f32) -> [(f32, f32); 4] {
    [polar(cx, cy, rm - half_len, a), polar(cx, cy, rm, a + half_w), polar(cx, cy, rm + half_len, a), polar(cx, cy, rm, a - half_w)]
}

/// A polyline `w` px wide, its joints rounded.
fn stroke(canvas: &mut Canvas, pts: &[(f32, f32)], w: f32) {
    for p in pts.windows(2) {
        vector::line(canvas, p[0].0, p[0].1, p[1].0, p[1].1, w, BLACK);
    }
    if w >= 1.8 {
        for &(x, y) in &pts[1..pts.len().saturating_sub(1)] {
            Path::circle(x, y, w / 2.0).fill(canvas, BLACK, Mode::Add);
        }
    }
}

/// A closed outline.
fn outline(canvas: &mut Canvas, pts: &[(f32, f32)], w: f32) {
    let mut closed = pts.to_vec();
    if let Some(&p) = pts.first() {
        closed.push(p);
    }
    stroke(canvas, &closed, w);
}

// --------------------------------------------------------------- the page

/// What the ending says, gathered by the app.
pub struct Words<'a> {
    /// "Your 3rd khatam" and how long it took.
    pub subtitle: String,
    /// The ayah's glyphs from its `ayahs.bin` record (empty while the
    /// frontend has not read it: the reference shows alone).
    pub ayah: &'a [GlyphRec],
    /// "Al-Baqarah 2:255".
    pub ayah_ref: String,
    pub hadith: &'static HadithEn,
    /// "Tap to go on" (the finished screen).
    pub hint: &'static str,
}

/// The visible part of the screen and the size of things on it.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Frame {
    fn landscape(&self) -> bool {
        self.w > self.h
    }
    /// One unit of the X4's portrait design (464 wide) here.
    fn s(&self) -> f32 {
        if self.landscape() { (self.w / 786.0).min(self.h / 464.0) } else { (self.w / 464.0).min(self.h / 786.0) }
    }
}

/// Draw the ending as it is at `step` onto `canvas` (cleared by the caller).
#[allow(clippy::too_many_arguments)]
pub fn draw(canvas: &mut Canvas, fonts: &dyn FontSource, cache: &mut GlyphCache, f: Frame, art: &Art, step: u8, words: &Words<'_>) {
    let s = f.s();
    let finished = step >= FINAL;
    let gray = |ink: u8| if finished { ink } else { BLACK };
    // Where things go: the medallion, and the text column.
    let (mcx, mcy, rad, col_x0, col_x1, mut y) = if f.landscape() {
        // Room for the stars around it (1.3 radii) on the screen.
        let rad = (f.h * 0.33).min(f.w * 0.19);
        let cx = f.x + f.w * 0.26;
        let x0 = f.x + f.w * 0.5;
        (cx, f.y + f.h * 0.5, rad, x0, f.x + f.w - 18.0 * s, f.y + 26.0 * s)
    } else {
        let rad = (f.w * 0.27).min(f.h * 0.15);
        let top = f.y + 92.0 * s;
        (f.x + f.w / 2.0, top + rad * 1.36, rad, f.x + 22.0 * s, f.x + f.w - 22.0 * s, 0.0)
    };
    let col_cx = (col_x0 + col_x1) / 2.0;
    let col_w = col_x1 - col_x0;

    // The title over everything, from the first frame.
    let title = 30.0 * s;
    let sub = 14.0 * s;
    if f.landscape() {
        centred(canvas, "Khatam complete", col_cx, y, title, BLACK);
        y += title * 1.45;
        centred(canvas, &words.subtitle, col_cx, y, sub, gray(DARK));
        y += sub * 2.6;
    } else {
        let ty = f.y + 26.0 * s;
        centred(canvas, "Khatam complete", f.x + f.w / 2.0, ty, title, BLACK);
        centred(canvas, &words.subtitle, f.x + f.w / 2.0, ty + title * 1.45, sub, gray(DARK));
        y = mcy + rad * 1.36;
    }

    art.draw(canvas, mcx, mcy, rad, step);

    if step < AYAH_STEP {
        return;
    }
    // The ayah, in the Mushaf's type, and where it is. The rule between
    // them: the hadith with its narrator and source always fits whole at
    // its smallest size (and the hint under it), so the ayah gets at most
    // what that leaves, and is set smaller to fit it.
    let bottom = f.y + f.h - 8.0 * s;
    let hint = 11.5 * s;
    let refs = 13.0 * s;
    let src = format!("Narrated by {} - Sahih al-Bukhari {}", words.hadith.narrator, words.hadith.number);
    let (_, _, hadith_min) = hadith_block(words.hadith.text, &src, MIN_HADITH * s, col_w);
    let below = 4.0 * s + refs * 2.2 + 14.0 * s + hadith_min + hint * 2.2;
    let ayah_room = (if f.landscape() { f.h * 0.36 } else { f.h * 0.17 }).min(bottom - y - below).max(0.0);
    let used = draw_ayah(canvas, fonts, cache, words.ayah, col_x0, col_x1, y, y + ayah_room, s);
    y = used + 4.0 * s;
    centred(canvas, &words.ayah_ref, col_cx, y, refs, gray(DARK));
    y += refs * 2.2;
    if !finished {
        return;
    }
    // A divider: a small star between two rules.
    let mid = y;
    let half = col_w * 0.32;
    vector::line(canvas, col_cx - half, mid, col_cx - 12.0 * s, mid, 1.2 * s.max(1.0), DARK);
    vector::line(canvas, col_cx + 12.0 * s, mid, col_cx + half, mid, 1.2 * s.max(1.0), DARK);
    vector::star8(col_cx, mid, 6.0 * s, 0.0).fill(canvas, BLACK, Mode::Over);
    y += 14.0 * s;
    // The hadith, as large as fits above the hint.
    let room = bottom - hint * 2.2 - y;
    let mut size = 16.0 * s;
    let (lines, src_lines, h) = loop {
        let block = hadith_block(words.hadith.text, &src, size, col_w);
        if block.2 <= room || size <= MIN_HADITH * s {
            break block;
        }
        size -= 0.5 * s;
    };
    for l in &lines {
        centred(canvas, l, col_cx, y, size, BLACK);
        y += size * 1.45;
    }
    y += size * 0.5;
    for l in &src_lines {
        centred(canvas, l, col_cx, y, size * 0.8, DARK);
        y += size * 0.8 * 1.45;
    }
    // The hint, where the hadith leaves room for it.
    if h <= room + hint {
        centred(canvas, words.hint, col_cx, bottom - hint * 1.3, hint, LIGHT.max(120));
    }
}

/// The hadith's lines and its source's at `size`, and their height.
fn hadith_block(text: &str, src: &str, size: f32, col_w: f32) -> (Vec<String>, Vec<String>, f32) {
    let lines = wrap(text, size, col_w);
    let src_lines = wrap(src, size * 0.8, col_w);
    let h = lines.len() as f32 * size * 1.45 + size * 0.5 + src_lines.len() as f32 * size * 0.8 * 1.45;
    (lines, src_lines, h)
}

/// The smallest the hadith is set (px on the X4), to stay readable.
const MIN_HADITH: f32 = 12.5;

/// The ayah reflowed between `left` and `right` from `top`, each line
/// centred, in the largest size (of a few) that fits above `bottom`.
/// Returns the bottom of the text.
#[allow(clippy::too_many_arguments)]
fn draw_ayah(canvas: &mut Canvas, fonts: &dyn FontSource, cache: &mut GlyphCache, glyphs: &[GlyphRec], left: f32, right: f32, top: f32, bottom: f32, s: f32) -> f32 {
    let Some(hafs) = fonts.face(FONT_ID_HAFS) else { return top };
    if glyphs.is_empty() || bottom <= top {
        return top;
    }
    let upem = hafs.units_per_em();
    let mut em = 31.0 * s;
    let (out, cfg) = loop {
        let lh = em * 1.75;
        let cfg = ReflowConfig { em_px: em, units_per_em: upem, right, left, first_baseline: top + em * 1.1, line_height: lh, justify: false };
        let r = reflow(glyphs, &cfg, 0);
        let h = em * 1.1 + (r.line_count.max(1) - 1) as f32 * lh + em * 0.55;
        if h <= bottom - top || em <= 20.0 * s {
            break (r, cfg);
        }
        em -= 1.0 * s;
    };
    // Centre each line (reflow sets them flush right).
    let line_of = |y: f32| libm::roundf((y - cfg.first_baseline) / cfg.line_height).max(0.0) as usize;
    let mut lefts = alloc::vec![f32::MAX; out.line_count.max(1)];
    for g in &out.glyphs {
        let l = line_of(g.y).min(lefts.len() - 1);
        lefts[l] = lefts[l].min(g.x);
    }
    for g in &out.glyphs {
        let l = line_of(g.y).min(lefts.len() - 1);
        let shift = (lefts[l] - left).max(0.0) / 2.0;
        if let Some(face) = fonts.face(g.font_id) {
            cache.draw_ink(canvas, face, g.font_id, g.glyph_id, g.scale, g.x - shift, g.y, BLACK);
        }
    }
    cfg.first_baseline + (out.line_count.max(1) - 1) as f32 * cfg.line_height + em * 0.75
}

/// `text` centred on `cx`, its box `size` tall from `y`.
fn centred(canvas: &mut Canvas, text: &str, cx: f32, y: f32, size: f32, ink: u8) {
    let w = uifont::text_width_px(text, size);
    uifont::draw_text_px(canvas, text, cx - w / 2.0, y, size, ink);
}

/// Break `text` into lines no wider than `max_w` at `size`.
pub fn wrap(text: &str, size: f32, max_w: f32) -> Vec<String> {
    let space = uifont::text_width_px(" ", size);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut w = 0.0;
    for word in text.split_whitespace() {
        let ww = uifont::text_width_px(word, size);
        if !cur.is_empty() && w + space + ww > max_w {
            lines.push(core::mem::take(&mut cur));
            w = 0.0;
        }
        if !cur.is_empty() {
            cur.push(' ');
            w += space;
        }
        cur.push_str(word);
        w += ww;
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_seed_draws_its_own_art_and_the_same_one_again() {
        let a = Art::new(1);
        assert_eq!(a, Art::new(1), "a seed always draws the same ending");
        let distinct: alloc::collections::BTreeSet<String> = (0..200u32).map(|s| format!("{:?}", Art::new(mix(&[s])))).collect();
        assert_eq!(distinct.len(), 200);
    }

    #[test]
    fn the_hadith_are_plain_ascii_and_short() {
        for h in HADITH_EN.iter() {
            assert!(h.text.chars().all(|c| (' '..='~').contains(&c)), "{}", h.number);
            assert!(h.text.len() <= 460 && !h.narrator.is_empty());
            assert!(h.text.chars().all(uifont::has_glyph), "{}", h.number);
        }
        // Different seeds reach every hadith.
        let seen: alloc::collections::BTreeSet<u16> = (0..2000u32).map(|s| hadith(mix(&[s])).number).collect();
        assert_eq!(seen.len(), HADITH_EN.len());
    }

    #[test]
    fn wrap_keeps_every_word_within_the_width() {
        let lines = wrap(HADITH_EN[0].text, 15.0, 300.0);
        assert!(lines.len() > 2);
        assert!(lines.iter().all(|l| uifont::text_width_px(l, 15.0) <= 300.0));
        assert_eq!(lines.join(" "), HADITH_EN[0].text.split_whitespace().collect::<Vec<_>>().join(" "));
    }

    #[test]
    fn frames_draw_in_black_only_until_the_last() {
        for seed in 0..40u32 {
            let art = Art::new(mix(&[seed, 7]));
            for step in 0..FINAL {
                let mut c = Canvas::new(300, 300);
                art.draw(&mut c, 150.0, 150.0, 100.0, step);
                // Anti-aliased edges aside, no gray fills: no run of mid tones.
                let mid = c.data.iter().filter(|&&v| (60..=200).contains(&v)).count();
                let ink = c.data.iter().filter(|&&v| v > 200).count();
                assert!(ink > 0, "seed {seed} step {step} drew nothing");
                assert!(mid < ink * 2, "seed {seed} step {step}: {mid} mid-tone px against {ink} ink");
            }
            let mut c = Canvas::new(300, 300);
            art.draw(&mut c, 150.0, 150.0, 100.0, FINAL);
            assert!(c.data.iter().any(|&v| v == DARK), "the finished medallion has its gray heart");
        }
    }

    #[test]
    fn finished_petals_keep_their_gray() {
        let mut found = 0;
        for seed in 0..400u32 {
            let art = Art::new(mix(&[seed, 11]));
            let Some(l) = art.layers.iter().find(|l| matches!(l.motif, Motif::Petals { .. }) && l.fill != 0) else { continue };
            let mut c = Canvas::new(300, 300);
            art.draw(&mut c, 150.0, 150.0, 100.0, FINAL);
            // The middle of the first petal.
            let (x, y) = polar(150.0, 150.0, (l.r0 + l.r1) / 2.0 * 100.0, angle(art.rot, 0, art.n));
            let v = c.data[y as usize * 300 + x as usize];
            assert!(v == l.fill || v == BLACK, "seed {seed}: petal middle is {v}, not its fill {}", l.fill);
            found += 1;
        }
        assert!(found > 5, "{found}");
    }

    #[test]
    fn the_hadith_and_its_source_fit_however_long_the_ayah() {
        // Every hadith beside a long ayah: the ayah gives way.
        let f = Frame { x: 8.0, y: 10.0, w: 464.0, h: 786.0 };
        let s = f.s();
        for h in HADITH_EN.iter() {
            let src = format!("Narrated by {} - Sahih al-Bukhari {}", h.narrator, h.number);
            let (_, _, min_h) = hadith_block(h.text, &src, MIN_HADITH * s, f.w - 44.0 * s);
            // Below the medallion, the reference, divider and hint.
            let top = f.y + 92.0 * s + (f.w * 0.27).min(f.h * 0.15) * 2.72;
            let left = f.y + f.h - 8.0 * s - top - (4.0 * s + 13.0 * s * 2.2 + 14.0 * s + 11.5 * s * 2.2);
            assert!(min_h < left - 60.0, "hadith {} leaves the ayah {:.0} px", h.number, left - min_h);
        }
    }

    #[test]
    fn the_drawing_grows_frame_by_frame() {
        for seed in 0..20u32 {
            let art = Art::new(mix(&[seed, 3]));
            let inked = |step| {
                let mut c = Canvas::new(300, 300);
                art.draw(&mut c, 150.0, 150.0, 100.0, step);
                c.data.iter().filter(|&&v| v > 127).count()
            };
            assert!(inked(0) < inked(MEDALLION - 1), "seed {seed}");
        }
    }
}
