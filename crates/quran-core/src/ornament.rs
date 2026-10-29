//! Decorative page frames in the manner of printed mushafs: an outer band of
//! repeating lozenges, a heavy rule, a tinted band and a thin inner rule.
//! Everything is drawn procedurally from the page size, so it works at any
//! resolution and costs nothing to store.

use crate::canvas::Canvas;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Frame {
    Off,
    /// Double rule only.
    Plain,
    /// Lozenge band + rules, with cartouches around the running header and
    /// the page number.
    Ornate,
}

/// How much of the page the frame takes on each side.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameMetrics {
    pub side: u32,
    pub top: u32,
    pub bottom: u32,
}

/// Light tint used inside the lozenges and for the band between the rules
/// (the printed mushaf uses a pale colour there).
const TINT: u8 = 44;
const LIGHT: u8 = 96;

impl Frame {
    /// Outer gap, ornament band width, heavy rule, tint band, thin rule,
    /// inner gap: all derived from the page width so that the proportions
    /// hold on the 480 px and 600 px panels alike.
    fn parts(self, width: u32) -> (i32, i32, i32, i32, i32, i32) {
        match self {
            Frame::Off => (0, 0, 0, 0, 0, 0),
            Frame::Plain => (6, 0, 2, 3, 1, 8),
            Frame::Ornate => (4, (width / 27).max(14) as i32, 3, 5, 1, 6),
        }
    }

    /// Outer gap and width of the ornament band (where the ornate frame
    /// puts the running header and the page number), if there is one.
    pub fn band(self, width: u32) -> Option<(i32, i32)> {
        let (gap, band, ..) = self.parts(width);
        (band > 0).then_some((gap, band))
    }

    pub fn metrics(self, width: u32) -> FrameMetrics {
        let (gap, band, heavy, tint, thin, inner) = self.parts(width);
        let band_gap = if band > 0 { 2 } else { 0 };
        let total = (gap + band + band_gap + heavy + tint + thin + inner) as u32;
        FrameMetrics { side: total, top: total, bottom: total }
    }

    /// Draw the frame on a cleared canvas (the text is drawn afterwards,
    /// inside the margins `metrics` reports).
    ///
    /// `x0`, `y0` is the frame's outer corner: the visible area's corner on a
    /// device whose bezel covers the panel's edge pixels.
    pub fn draw(self, canvas: &mut Canvas, x0: i32, y0: i32, width: u32, height: u32) {
        if self == Frame::Off {
            return;
        }
        let (gap, band, heavy, tint, thin, _inner) = self.parts(width);
        let (w, h) = (width as i32, height as i32);
        let mut o = gap;
        if band > 0 {
            lozenge_band(canvas, x0, y0, w, h, o, band);
            o += band + 2;
        }
        // Heavy rule, tinted band, thin rule.
        canvas.stroke_rect(x0 + o, y0 + o, w - 2 * o, h - 2 * o, heavy, 255);
        o += heavy;
        canvas.stroke_rect(x0 + o, y0 + o, w - 2 * o, h - 2 * o, tint, TINT);
        o += tint;
        canvas.stroke_rect(x0 + o, y0 + o, w - 2 * o, h - 2 * o, thin, 255);
    }
}

/// A chain of lozenges with a dot between each pair, along all four sides,
/// with a rosette in each corner. Drawn in a `w`×`h` box whose corner is
/// (`x0`, `y0`) on the canvas.
fn lozenge_band(canvas: &mut Canvas, x0: i32, y0: i32, w: i32, h: i32, o: i32, b: i32) {
    let half = b as f32 / 2.0;
    let r = half - 3.0;
    // Side lengths between the corner cells, and a period that divides them
    // so the chain meets the corners cleanly.
    let run_x = (w - 2 * o - 2 * b) as f32;
    let run_y = (h - 2 * o - 2 * b) as f32;
    let period_x = run_x / libm::roundf(run_x / b as f32).max(1.0);
    let period_y = run_y / libm::roundf(run_y / b as f32).max(1.0);
    for y in o..h - o {
        for x in o..w - o {
            let in_x = x < o + b || x >= w - o - b;
            let in_y = y < o + b || y >= h - o - b;
            if !in_x && !in_y {
                continue;
            }
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let cov = if in_x && in_y {
                // Corner cell: a rosette (diamond ring with a filled centre).
                let cx = if x < o + b { o as f32 + half } else { w as f32 - o as f32 - half };
                let cy = if y < o + b { o as f32 + half } else { h as f32 - o as f32 - half };
                rosette(px - cx, py - cy, half)
            } else if in_y {
                // Top / bottom run: u along x, v across the band.
                let cy = if y < o + b { o as f32 + half } else { h as f32 - o as f32 - half };
                let u = px - (o + b) as f32;
                motif(u, py - cy, period_x, r, half)
            } else {
                let cx = if x < o + b { o as f32 + half } else { w as f32 - o as f32 - half };
                let u = py - (o + b) as f32;
                motif(u, px - cx, period_y, r, half)
            };
            if cov > 0 {
                canvas.blend(x0 + x, y0 + y, cov);
            }
        }
    }
}

/// Coverage for one point of the repeating motif: `u` along the band
/// (period `p`), `v` across it (0 = centre line).
fn motif(u: f32, v: f32, p: f32, r: f32, half: f32) -> u8 {
    // Position within the cell, centred on the lozenge.
    let uc = u - (libm::floorf(u / p) + 0.5) * p;
    let d = uc.abs() + v.abs();
    // Lozenge ring (anti-aliased), lightly filled, with a dark centre.
    let ring = 1.4 - (d - r).abs();
    if ring > 0.0 {
        return (255.0 * ring.min(1.0)) as u8;
    }
    if d < 2.2 {
        return 255;
    }
    if d < r - 1.5 {
        return LIGHT;
    }
    // Dot between lozenges, on the centre line.
    let du = (uc.abs() - p / 2.0).abs();
    if du * du + v * v < 2.4 * 2.4 {
        return 255;
    }
    // Thin edge lines along both sides of the band.
    if (v.abs() - (half - 1.0)).abs() < 0.6 {
        return 150;
    }
    0
}

fn rosette(dx: f32, dy: f32, half: f32) -> u8 {
    let r = half - 2.5;
    let d = dx.abs() + dy.abs();
    let ring = 1.4 - (d - r).abs();
    if ring > 0.0 {
        return (255.0 * ring.min(1.0)) as u8;
    }
    if d < r - 1.5 {
        // Four petals: a smaller diamond rotated 45° = a square.
        let s = dx.abs().max(dy.abs());
        if s < 2.0 {
            return 255;
        }
        return if (s - (r * 0.45)).abs() < 0.8 { 255 } else { LIGHT };
    }
    let s = dx.abs().max(dy.abs());
    if (s - (half - 1.0)).abs() < 0.6 {
        return 150;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_and_drawing() {
        assert_eq!(Frame::Off.metrics(600).side, 0);
        let m = Frame::Ornate.metrics(600);
        assert!(m.side > 30 && m.side < 60, "{m:?}");
        let mut c = Canvas::new(600, 800);
        Frame::Ornate.draw(&mut c, 0, 0, 600, 800);
        // Something was drawn in the band and nothing in the middle.
        assert!(c.data.iter().any(|&p| p > 0));
        assert_eq!(c.get(300, 400), 0);
        let mut c = Canvas::new(480, 800);
        Frame::Plain.draw(&mut c, 0, 0, 480, 800);
        assert!(c.data.iter().any(|&p| p == 255));
    }
}
