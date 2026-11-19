//! Mode B: reflow shaped ayah runs into lines of a given pixel width.

use alloc::vec::Vec;

use quran_pack::GlyphRec;

use crate::layout::PlacedGlyph;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReflowConfig {
    /// Pixel size of one em of the HAFS font.
    pub em_px: f32,
    pub units_per_em: u16,
    /// Right and left edges of the text column, in pixels.
    pub right: f32,
    pub left: f32,
    /// Baseline of the first line and distance between baselines.
    pub first_baseline: f32,
    pub line_height: f32,
    /// Justify full lines by widening inter-word gaps.
    pub justify: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Reflowed {
    pub glyphs: Vec<PlacedGlyph>,
    pub line_count: usize,
}

/// Break `glyphs` (logical order, with `GLYPH_BREAK_BEFORE` / `GLYPH_SPACE`
/// flags) into lines no wider than `right - left`, right-aligned.
///
/// Several ayahs can be reflowed as one paragraph by concatenating their
/// runs (the ayah number glyphs are part of the runs).
pub fn reflow(glyphs: &[GlyphRec], cfg: &ReflowConfig, line_index: u8) -> Reflowed {
    let scale = cfg.em_px / cfg.units_per_em as f32;
    let width = cfg.right - cfg.left;
    let mut out = Reflowed::default();

    // Split into words at break opportunities. A "word" here is the run of
    // glyphs from one break opportunity to the next, with trailing spaces
    // separated so they can be dropped at line ends.
    let mut words: Vec<(usize, usize)> = Vec::new(); // [start, end) glyph index ranges
    let mut start = 0;
    for (i, g) in glyphs.iter().enumerate() {
        if i > 0 && g.can_break_before() {
            words.push((start, i));
            start = i;
        }
    }
    if start < glyphs.len() {
        words.push((start, glyphs.len()));
    }

    let adv = |range: (usize, usize), drop_trailing_space: bool| -> f32 {
        let mut a = 0.0;
        for g in &glyphs[range.0..range.1] {
            if drop_trailing_space && g.is_space() {
                continue;
            }
            a += g.x_advance as f32 * scale;
        }
        a
    };

    let mut line: Vec<(usize, usize)> = Vec::new();
    let mut line_w = 0.0f32;
    let mut baseline = cfg.first_baseline;

    let flush = |line: &mut Vec<(usize, usize)>, last: bool, baseline: f32, out: &mut Reflowed| {
        if line.is_empty() {
            return;
        }
        let n = line.len();
        let natural: f32 = line.iter().enumerate().map(|(i, &r)| adv(r, i + 1 == n)).sum();
        let gap = if cfg.justify && !last && n > 1 { (width - natural).max(0.0) / (n - 1) as f32 } else { 0.0 };
        let mut pen = cfg.right;
        for (wi, &(s, e)) in line.iter().enumerate() {
            if wi > 0 {
                pen -= gap;
            }
            for g in &glyphs[s..e] {
                if wi + 1 == n && g.is_space() {
                    continue;
                }
                pen -= g.x_advance as f32 * scale;
                out.glyphs.push(PlacedGlyph {
                    font_id: g.font_id,
                    glyph_id: g.glyph_id,
                    x: pen + g.x_offset as f32 * scale,
                    y: baseline - g.y_offset as f32 * scale,
                    scale,
                    ayah: g.ayah,
                    line: line_index,
                    ink: 255,
                    word_start: g.is_word_start(),
                    // Mode B's cluster is a character index, not a word.
                    word: 0,
                });
            }
        }
        out.line_count += 1;
        line.clear();
    };

    for &w in &words {
        let w_full = adv(w, false);
        let w_trim = adv(w, true);
        if !line.is_empty() && line_w + w_trim > width {
            flush(&mut line, false, baseline, &mut out);
            baseline += cfg.line_height;
            line_w = 0.0;
        }
        line.push(w);
        line_w += w_full;
    }
    flush(&mut line, true, baseline, &mut out);
    out
}
