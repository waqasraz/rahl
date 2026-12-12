//! Layout, justification and glyph rasterization for the Quran reader.
//!
//! Inputs: a page's glyph runs (from `quran-pack`) and TrueType font bytes.
//! Output: an 8-bit coverage framebuffer (0 = no ink, 255 = full ink), then a
//! panel-format conversion stage (gray levels or 1-bit).
//!
//! `no_std + alloc`; no platform code. Unit tests run on the host.

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod app;
pub mod cache;
pub mod canvas;
pub mod clock;
pub mod fonts;
pub mod glf;
pub mod fontstore;
pub mod gesture;
pub mod hadith;
pub mod hifz;
pub mod hijri;
pub mod layout;
pub mod ornament;
pub mod output;
pub mod progress;
pub mod raster;
pub mod reflow;
pub mod time;
pub mod tzdb;
pub mod uifont;
pub mod vector;

pub use cache::GlyphCache;
pub use canvas::Canvas;
pub use fonts::{FontSource, Glyphs};
pub use gesture::TapGate;
pub use layout::{layout_page, LayoutConfig, PageLayout, PlacedGlyph, Rect};
pub use raster::GlyphRasterizer;

pub use quran_pack;
pub use ttf_parser;

/// Render a page straight into a coverage canvas (uncached rasterization).
pub fn render_page(
    page: &quran_pack::PageData<'_>,
    fonts: &dyn FontSource,
    cfg: &LayoutConfig,
    canvas: &mut Canvas,
    rasterizer: &mut GlyphRasterizer,
) -> Result<PageLayout, layout::LayoutError> {
    let layout = layout_page(page, fonts, cfg)?;
    layout.draw(fonts, canvas, rasterizer);
    Ok(layout)
}

/// Rasterize every glyph a page needs into the cache without drawing, so the
/// following page turn is a sequence of cached blits.
pub fn prefetch_page(
    page: &quran_pack::PageData<'_>,
    fonts: &dyn FontSource,
    cfg: &LayoutConfig,
    cache: &mut GlyphCache,
) -> Result<(), layout::LayoutError> {
    let layout = layout_page(page, fonts, cfg)?;
    for g in &layout.glyphs {
        if let Some(face) = fonts.face(g.font_id) {
            cache.warm(face, g.font_id, g.glyph_id, g.scale, g.x, g.y, g.ink);
        }
    }
    Ok(())
}

/// Render a page through the glyph cache (the device path).
pub fn render_page_cached(
    page: &quran_pack::PageData<'_>,
    fonts: &dyn FontSource,
    cfg: &LayoutConfig,
    canvas: &mut Canvas,
    cache: &mut GlyphCache,
) -> Result<PageLayout, layout::LayoutError> {
    let layout = layout_page(page, fonts, cfg)?;
    layout.draw_cached(fonts, canvas, cache);
    Ok(layout)
}
