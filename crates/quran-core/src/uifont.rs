//! UI labels (menus, settings): Inter, a proportional sans, rasterized with
//! anti-aliasing at the size each label is drawn at. The Quran text never
//! goes through this.
//!
//! Sizes are still given as a `zoom`, the unit the layout code was written
//! in when this was a 5×7 pixel font: text drawn at `y` with `zoom` sits in a
//! box `7 * zoom` pixels tall, capitals filling most of it and standing on
//! its bottom edge. Descenders (g, p, y) hang a little below the box.
//!
//! The fonts are Inter (SIL OFL 1.1, `assets/OFL-Inter.txt`), cut to static
//! static Medium instance (opsz 14) and subset to printable ASCII plus a few
//! marks.

use alloc::string::String;

use ab_glyph_rasterizer::Rasterizer;
use ttf_parser::{Face, GlyphId};

use crate::canvas::Canvas;
use crate::raster::{ceil_i32, floor_i32, Sink};

static MEDIUM: &[u8] = include_bytes!("../assets/ui-inter-medium.ttf");

/// Capital height as a share of the old `7 * zoom` box.
const CAP_SHARE: f32 = 0.86;

/// The built-in UI face (one weight for every size).
fn face(_zoom: u32) -> Face<'static> {
    Face::parse(MEDIUM, 0).expect("built-in UI font")
}

/// Pixels per font unit, and the baseline offset from the box top.
fn metrics(face: &Face<'_>, zoom: u32) -> (f32, i32) {
    let box_h = 7.0 * zoom.max(1) as f32;
    (scale_px(face, box_h), box_h as i32)
}

/// Pixels per font unit for a `size`-pixel box.
fn scale_px(face: &Face<'_>, size: f32) -> f32 {
    let cap = face.capital_height().unwrap_or(1490) as f32;
    size * CAP_SHARE / cap
}

/// Width in pixels of `text` in a box `size` pixels tall (any size, where
/// [`text_width`] takes whole zoom steps of 7 px).
pub fn text_width_px(text: &str, size: f32) -> f32 {
    let f = face(0);
    let scale = scale_px(&f, size);
    text.chars().map(|c| advance(&f, c, scale)).sum()
}

/// [`draw_text`] in a box `size` pixels tall, at a fractional position.
pub fn draw_text_px(canvas: &mut Canvas, text: &str, x: f32, y: f32, size: f32, cov: u8) {
    let f = face(0);
    let scale = scale_px(&f, size);
    let baseline = y + size;
    let mut r = Rasterizer::new(1, 1);
    let mut pen = x;
    for ch in text.chars() {
        let g = f.glyph_index(ch).unwrap_or(GlyphId(0));
        draw_glyph(canvas, &mut r, &f, g, scale, pen, baseline, cov);
        pen += f.glyph_hor_advance(g).unwrap_or(0) as f32 * scale;
    }
}

/// Horizontal advance of `ch` in pixels (missing characters use .notdef).
fn advance(face: &Face<'_>, ch: char, scale: f32) -> f32 {
    let g = face.glyph_index(ch).unwrap_or(GlyphId(0));
    face.glyph_hor_advance(g).unwrap_or(0) as f32 * scale
}

/// True when `ch` has its own glyph (anything else draws as a box).
pub fn has_glyph(ch: char) -> bool {
    face(3).glyph_index(ch).is_some()
}

/// Width in pixels of `text` at `zoom`.
pub fn text_width(text: &str, zoom: u32) -> u32 {
    let f = face(zoom);
    let (scale, _) = metrics(&f, zoom);
    let w: f32 = text.chars().map(|c| advance(&f, c, scale)).sum();
    ceil_i32(w).max(0) as u32
}

/// `text` cut to fit `max_w` pixels at `zoom`, ending in "..." when cut.
pub fn fit(text: &str, zoom: u32, max_w: i32) -> String {
    if text_width(text, zoom) as i32 <= max_w {
        return String::from(text);
    }
    let f = face(zoom);
    let (scale, _) = metrics(&f, zoom);
    let room = max_w as f32 - 3.0 * advance(&f, '.', scale);
    let mut out = String::new();
    let mut w = 0.0;
    for c in text.chars() {
        w += advance(&f, c, scale);
        if w > room {
            break;
        }
        out.push(c);
    }
    let keep = out.trim_end().len();
    out.truncate(keep);
    out.push_str("...");
    out
}

/// Draw `text` with the top of its `7 * zoom` box at `y`, starting at `x`.
/// `cov` is the ink coverage (255 = black, 0 = paper, for text on a filled
/// background); edge pixels blend toward it.
pub fn draw_text(canvas: &mut Canvas, text: &str, x: i32, y: i32, zoom: u32, cov: u8) {
    let f = face(zoom);
    let (scale, base) = metrics(&f, zoom);
    let baseline = (y + base) as f32;
    let mut r = Rasterizer::new(1, 1);
    let mut pen = x as f32;
    for ch in text.chars() {
        let g = f.glyph_index(ch).unwrap_or(GlyphId(0));
        draw_glyph(canvas, &mut r, &f, g, scale, pen, baseline, cov);
        pen += f.glyph_hor_advance(g).unwrap_or(0) as f32 * scale;
    }
}

/// Rasterize glyph `g` with its origin at (`x`, `y`) (baseline, pixels)
/// and composite it toward `cov` (see [`put`]).
#[allow(clippy::too_many_arguments)]
fn draw_glyph(canvas: &mut Canvas, r: &mut Rasterizer, face: &Face<'_>, g: GlyphId, scale: f32, x: f32, y: f32, cov: u8) {
    let Some(bbox) = face.glyph_bounding_box(g) else {
        return;
    };
    let px0 = floor_i32(x + bbox.x_min as f32 * scale) - 1;
    let py0 = floor_i32(y - bbox.y_max as f32 * scale) - 1;
    let px1 = ceil_i32(x + bbox.x_max as f32 * scale) + 1;
    let py1 = ceil_i32(y - bbox.y_min as f32 * scale) + 1;
    let (w, h) = ((px1 - px0).max(1) as usize, (py1 - py0).max(1) as usize);
    if w > 1024 || h > 1024 {
        return;
    }
    r.reset(w, h);
    let mut sink = Sink::new(r, scale, x - px0 as f32, y - py0 as f32);
    if face.outline_glyph(g, &mut sink).is_none() {
        return;
    }
    put(canvas, r, px0, py0, cov);
}

/// Composite the rasterizer's coverage at (`px0`, `py0`): each pixel moves
/// toward `cov` by its coverage, so text works on paper and on a fill.
fn put(canvas: &mut Canvas, r: &Rasterizer, px0: i32, py0: i32, cov: u8) {
    let (cw, ch) = (canvas.width as i32, canvas.height as i32);
    let to = cov as i32;
    r.for_each_pixel_2d(|gx, gy, a| {
        let (cx, cy) = (px0 + gx as i32, py0 + gy as i32);
        if a <= 0.002 || cx < 0 || cy < 0 || cx >= cw || cy >= ch {
            return;
        }
        let p = &mut canvas.data[cy as usize * canvas.width + cx as usize];
        let from = *p as i32;
        let d = (to - from) as f32 * a.min(1.0);
        *p = (from + if d >= 0.0 { d + 0.5 } else { d - 0.5 } as i32) as u8;
    });
}

/// An open chevron (the "more" mark on rows, the arrows of a sliding card)
/// centred on (`cx`, `cy`), `half` pixels from its middle to each arm's end,
/// pointing right or left.
pub fn chevron(canvas: &mut Canvas, cx: i32, cy: i32, half: i32, right: bool, cov: u8) {
    use ab_glyph_rasterizer::point;
    let half = half.max(2) as f32;
    let stroke = (half * 0.32).max(2.0);
    let (w, h) = ((half + stroke) as usize * 2 + 4, (half + stroke) as usize * 2 + 4);
    let (px0, py0) = (cx - w as i32 / 2, cy - h as i32 / 2);
    let (ox, oy) = ((cx - px0) as f32 + 0.5, (cy - py0) as f32 + 0.5);
    let dir = if right { 1.0 } else { -1.0 };
    // Arm ends and tip, the tip pushed out so the stroke stays centred.
    let reach = half * 0.5;
    let tip = (ox + dir * reach, oy);
    let ends = [(ox - dir * reach, oy - half), (ox - dir * reach, oy + half)];
    let mut r = Rasterizer::new(w, h);
    for (ex, ey) in ends {
        // A quad around the segment end → tip, `stroke` wide.
        let (dx, dy) = (tip.0 - ex, tip.1 - ey);
        let len = libm::sqrtf(dx * dx + dy * dy);
        let (nx, ny) = (-dy / len * stroke / 2.0, dx / len * stroke / 2.0);
        // Run past the tip by half a stroke so the two arms meet in a point.
        let (tx, ty) = (tip.0 + dx / len * stroke / 2.0, tip.1 + dy / len * stroke / 2.0);
        let q = [point(ex + nx, ey + ny), point(tx + nx, ty + ny), point(tx - nx, ty - ny), point(ex - nx, ey - ny)];
        // Same winding for both arms, so where they overlap stays solid.
        let q = if (q[1].x - q[0].x) * (q[2].y - q[0].y) - (q[1].y - q[0].y) * (q[2].x - q[0].x) < 0.0 { [q[0], q[3], q[2], q[1]] } else { q };
        for i in 0..4 {
            r.draw_line(q[i], q[(i + 1) % 4]);
        }
    }
    put(canvas, &r, px0, py0, cov);
}

/// Draw text centred on `cx`.
pub fn draw_text_centered(canvas: &mut Canvas, text: &str, cx: i32, y: i32, zoom: u32, cov: u8) {
    draw_text(canvas, text, cx - text_width(text, zoom) as i32 / 2, y, zoom, cov);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_printable_ascii_character_has_a_glyph() {
        for b in 32u8..127 {
            assert!(has_glyph(b as char), "{:?} has no glyph", b as char);
        }
        assert!(!has_glyph('\u{0645}'));
    }

    #[test]
    fn proportional_and_scales_with_zoom() {
        assert!(text_width("iii", 3) < text_width("WWW", 3));
        let (a, b) = (text_width("Settings", 2), text_width("Settings", 4));
        assert!(b > a * 3 / 2 && b < a * 5 / 2, "{a} {b}");
    }

    #[test]
    fn capitals_fill_the_box_and_sit_on_its_bottom() {
        let mut c = Canvas::new(200, 60);
        draw_text(&mut c, "HE", 4, 10, 3, 255);
        let rows: alloc::vec::Vec<usize> = (0..60).filter(|&y| (0..200).any(|x| c.get(x, y) > 128)).collect();
        let (top, bottom) = (rows[0], *rows.last().unwrap());
        assert!((29..=31).contains(&bottom), "bottom {bottom}");
        assert!(bottom - top + 1 >= 16 && bottom - top < 21, "cap {}", bottom - top + 1);
    }

    #[test]
    fn inverted_text_on_a_fill() {
        let mut c = Canvas::new(60, 30);
        c.fill_rect(0, 0, 60, 30, 255);
        draw_text(&mut c, "I", 10, 4, 4, 0);
        assert!(c.data.contains(&0));
    }

    #[test]
    fn fit_cuts_with_dots() {
        let long = "Al-Baqarah and a very long name";
        let s = fit(long, 2, 80);
        assert!(s.ends_with("...") && text_width(&s, 2) as i32 <= 80, "{s}");
        assert_eq!(fit("Juz", 2, 80), "Juz");
    }
}
