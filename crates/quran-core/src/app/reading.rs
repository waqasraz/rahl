//! The reading screen: the frame, the page, its running header, the
//! bookmark ribbon and the page number. [`App::render`] draws it at once;
//! [`PageRender`] draws it a slice at a time, so idle work (a frontend
//! drawing the next page ahead of a turn) can stop between slices for input
//! and pick up where it left off.

use alloc::vec::Vec;

use quran_pack::{PackIndex, PageData};

use super::{App, FrameKey, Screen};
use crate::cache::GlyphCache;
use crate::canvas::Canvas;
use crate::fonts::FontSource;
use crate::layout::{layout_page, LayoutConfig, LayoutError, PageLayout};
use crate::ornament::Frame;
use crate::output::Ink;

/// The stages of drawing the reading screen, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// A blank canvas.
    Clear,
    /// The decorative frame.
    Frame,
    /// The page laid out, a magnified line's card and the plain header
    /// frames drawn.
    Layout,
    /// The page's glyphs.
    Glyphs,
    /// The running header.
    Header,
    /// The bookmark ribbon and the page number.
    Footer,
    Done,
}

/// How far the drawing of a reading screen has got.
#[derive(Debug, Clone)]
pub(super) struct Drawing {
    stage: Stage,
    /// The page's glyphs, placed (from the layout until the last glyph).
    layout: Option<PageLayout>,
    /// Glyphs drawn so far.
    glyphs: usize,
}

impl Drawing {
    /// From the start: the canvas is cleared first.
    fn new() -> Self {
        Drawing { stage: Stage::Clear, layout: None, glyphs: 0 }
    }

    /// On a canvas that is clear already.
    pub(super) fn cleared() -> Self {
        Drawing { stage: Stage::Frame, ..Self::new() }
    }
}

impl App {
    /// Draw the reading screen on from where `at` got to, until it is done
    /// (true) or `stop` says to stop (false: call again to go on). `stop` is
    /// asked between steps: one glyph, or one of the other stages. Between
    /// calls nothing else may draw on `canvas`, while the fonts and the
    /// glyph cache may serve other screens (each call puts the cache's Bold
    /// setting back). `page` is the same record each call.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_reading(
        &self,
        at: &mut Drawing,
        idx: &PackIndex<'_>,
        page: Option<&PageData<'_>>,
        fonts: &dyn FontSource,
        canvas: &mut Canvas,
        cache: &mut GlyphCache,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<bool, LayoutError> {
        cache.set_bold(self.state.settings.ink == Ink::Bold);
        let cfg = self.layout_config();
        let frame = self.frame();
        loop {
            match at.stage {
                Stage::Clear => {
                    canvas.clear();
                    at.stage = Stage::Frame;
                }
                Stage::Frame => {
                    frame.draw(
                        canvas,
                        cfg.inset_left as i32,
                        cfg.inset_top as i32,
                        cfg.width - cfg.inset_left - cfg.inset_right,
                        cfg.height - cfg.inset_top - cfg.inset_bottom,
                    );
                    at.stage = Stage::Layout;
                }
                Stage::Layout => {
                    if let Some(pd) = page {
                        let mut layout = layout_page(pd, fonts, &cfg)?;
                        self.mask_session(&mut layout, fonts, canvas);
                        let card = self.zoom_line(pd).and_then(|l| layout.magnify(pd, fonts, &cfg, l));
                        if let Some(c) = card {
                            canvas.stroke_rounded_rect(c.x, c.y, c.w, c.h, 10, 2, 255);
                        }
                        layout.draw_frames(canvas);
                        at.layout = Some(layout);
                        at.stage = Stage::Glyphs;
                    } else {
                        at.stage = Stage::Footer;
                    }
                }
                Stage::Glyphs => {
                    if let Some(layout) = &at.layout {
                        let n = layout.glyphs.len();
                        while at.glyphs < n {
                            layout.draw_glyph_cached(at.glyphs, fonts, canvas, cache);
                            at.glyphs += 1;
                            if at.glyphs < n && stop() {
                                return Ok(false);
                            }
                        }
                    }
                    at.layout = None;
                    at.stage = Stage::Header;
                }
                Stage::Header => {
                    if self.session.is_some() {
                        self.draw_session_band(idx, canvas, &cfg);
                    } else if let Some(pd) = page {
                        self.draw_running_header(idx, pd, fonts, canvas, cache, &cfg);
                    }
                    at.stage = Stage::Footer;
                }
                Stage::Footer => {
                    self.draw_footer(fonts, canvas, cache, &cfg, frame);
                    at.stage = Stage::Done;
                }
                Stage::Done => return Ok(true),
            }
            if at.stage != Stage::Done && stop() {
                return Ok(false);
            }
        }
    }

    /// The bookmark ribbon and the page number (in a cartouche cut into the
    /// ornament band when the page is framed).
    fn draw_footer(&self, fonts: &dyn FontSource, canvas: &mut Canvas, cache: &mut GlyphCache, cfg: &LayoutConfig, frame: Frame) {
        if self.is_bookmarked() {
            // Small ribbon at the top-left corner.
            let x = cfg.inset_left as i32 + self.base().margin_left as i32 / 2;
            let y = cfg.inset_top as i32;
            canvas.fill_rect(x, y, 10, 22, 255);
            canvas.fill_rect(x + 3, y + 14, 4, 6, 0);
        }
        // Page number: centred in the footer band, or in a cartouche
        // cut into the bottom ornament band when the page is framed.
        let visible = cfg.width - cfg.inset_left - cfg.inset_right;
        if let Some((gap, band)) = frame.band(visible) {
            let (cw, ch) = (band * 3, band + 6);
            let cx = (cfg.inset_left + visible / 2) as i32;
            let cy = (cfg.height - cfg.inset_bottom) as i32 - gap - band / 2;
            canvas.fill_rect(cx - cw / 2, cy - ch / 2, cw, ch, 0);
            canvas.stroke_rounded_rect(cx - cw / 2, cy - ch / 2, cw, ch, ch / 2, 2, 255);
            self.draw_number(fonts, canvas, cache, self.state.page as u32, cx as f32, cy as f32 + 6.0, 16.0, 1);
        } else {
            let footer_mid = (cfg.height - cfg.margin_bottom) as f32 - cfg.footer_h as f32 / 2.0;
            let cx = (cfg.inset_left + visible / 2) as f32;
            self.draw_number(fonts, canvas, cache, self.state.page as u32, cx, footer_mid + 6.0, 16.0, 1);
            if self.sideways().is_some() {
                // Which third of the page this is: three marks after
                // the number, the current one filled.
                let third = self.state.settings.third.min(2) as i32;
                for i in 0..3 {
                    let (x, y) = (cx as i32 + 30 + i * 13, footer_mid as i32 - 4);
                    if i == third {
                        canvas.fill_rect(x, y, 8, 8, 255);
                    } else {
                        canvas.stroke_rect(x, y, 8, 8, 1, 255);
                    }
                }
            }
        }
    }
}

/// A reading screen drawn a slice at a time into a canvas of its own, so
/// the drawing survives the foreground drawing other screens in between.
/// It draws exactly what [`App::render`] draws for the same screen.
pub struct PageRender {
    app: App,
    record: Option<Vec<u8>>,
    at: Drawing,
    canvas: Canvas,
}

impl PageRender {
    /// Draw `app`'s reading screen (whatever screen `app` is on now) with
    /// its page's `record` (`None`: no page, as `App::render` draws it
    /// without one), into `canvas`, which takes the screen's size.
    pub fn new(mut app: App, record: Option<Vec<u8>>, mut canvas: Canvas) -> Self {
        app.screen = Screen::Reading;
        let (w, h) = app.screen_size();
        canvas.resize(w as usize, h as usize);
        PageRender { app, record, at: Drawing::new(), canvas }
    }

    /// The reader whose screen this is.
    pub fn app(&self) -> &App {
        &self.app
    }

    /// The frame this draws.
    pub fn key(&self) -> FrameKey {
        self.app.frame_key()
    }

    /// Draw on until the screen is done (true) or `stop` says to stop
    /// (false; asked between glyphs and stages). The page's fonts must be
    /// loaded for every call: a glyph whose font is missing is skipped.
    pub fn step(&mut self, idx: &PackIndex<'_>, fonts: &dyn FontSource, cache: &mut GlyphCache, stop: &mut dyn FnMut() -> bool) -> Result<bool, LayoutError> {
        let page = self.record.as_deref().and_then(|b| PageData::parse(b).ok());
        self.app.draw_reading(&mut self.at, idx, page.as_ref(), fonts, &mut self.canvas, cache, stop)
    }

    /// Drawn to the end.
    pub fn done(&self) -> bool {
        self.at.stage == Stage::Done
    }

    /// The drawing: the whole screen once [`done`](Self::done).
    pub fn canvas(&self) -> &Canvas {
        &self.canvas
    }

    /// The canvas back, to draw something else in.
    pub fn into_canvas(self) -> Canvas {
        self.canvas
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use alloc::string::String;
    use std::path::PathBuf;

    use super::*;
    use crate::app::{Persisted, Sideways, View, Zoom};
    use crate::fontstore::{FontLoader, FontStore};

    struct Disk {
        dir: PathBuf,
        paths: Vec<(u16, String)>,
    }

    impl FontLoader for Disk {
        fn load(&mut self, id: u16) -> Option<Vec<u8>> {
            std::fs::read(self.dir.join(&self.paths.iter().find(|(i, _)| *i == id)?.1)).ok()
        }
    }

    /// The test pack (`out/pack`, pages 1-3 as CI builds it): index,
    /// pages.bin and its directory.
    fn test_pack() -> Option<(Vec<u8>, Vec<u8>, PathBuf)> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out/pack");
        Some((std::fs::read(dir.join("pack.idx")).ok()?, std::fs::read(dir.join("pages.bin")).ok()?, dir))
    }

    fn record(idx: &PackIndex<'_>, pages: &[u8], p: u16) -> Option<Vec<u8>> {
        let l = idx.page_loc(p).ok().filter(|l| l.len > 0)?;
        pages.get(l.offset as usize..(l.offset + l.len) as usize).map(|b| b.to_vec())
    }

    /// The looks a reading screen can have: every stage's branches.
    fn looks() -> Vec<fn(&mut App)> {
        alloc::vec![
            |_| {},
            |a| a.state.settings.ink = Ink::Bold,
            |a| a.state.settings.ink = Ink::Normal,
            |a| a.state.settings.frame = Frame::Ornate,
            |a| a.state.settings.frame = Frame::Plain,
            |a| a.state.settings.view = View::BottomHalf,
            |a| {
                a.caps.sideways = true;
                a.state.settings.sideways = Sideways::Left;
                a.state.settings.third = 1;
            },
            |a| a.zoom = Some(Zoom { line: 4, forward: true }),
            |a| {
                a.state.bookmarks = alloc::vec![a.state.page];
                a.state.settings.frame = Frame::Ornate;
            },
        ]
    }

    #[test]
    fn a_page_drawn_a_step_at_a_time_is_the_page_drawn_at_once() {
        let Some((idx_bytes, pages, dir)) = test_pack() else {
            std::eprintln!("out/pack missing: skipping");
            return;
        };
        let idx = PackIndex::parse(&idx_bytes).unwrap();
        let mut loader = Disk { dir: dir.clone(), paths: idx.fonts().map(|f| (f.id, f.path)).collect() };
        let mut fonts = FontStore::new(8);
        for id in quran_pack::SHARED_FONTS {
            fonts.ensure(id, true, &mut loader);
        }
        let present: Vec<u16> = (1..=quran_pack::PAGE_COUNT).filter(|&p| record(&idx, &pages, p).is_some()).collect();
        assert!(!present.is_empty());
        for &p in &present {
            fonts.ensure_page(p, &mut loader);
        }
        let faces = fonts.faces();
        let mut cache = GlyphCache::new(8 << 20);
        let mut other = Canvas::new(480, 800);
        for &p in &present {
            for look in looks() {
                let mut app = App::new(Persisted { page: p, ..Default::default() });
                look(&mut app);
                let rec = record(&idx, &pages, p);
                let pd = rec.as_deref().and_then(|b| PageData::parse(b).ok());
                let glyphs = pd.as_ref().map(|d| d.glyph_count());
                let look_shows_all = |a: &App| a.state.settings.view == View::Full && a.sideways().is_none() && a.zoom.is_none();
                let (w, h) = app.screen_size();
                let mut want = Canvas::new(w as usize, h as usize);
                app.render(&idx, pd.as_ref(), &faces, &mut want, &mut cache).unwrap();

                // One step a call, and between some calls another screen
                // drawn through the same cache with another ink weight.
                let mut r = PageRender::new(app.clone(), rec.clone(), Canvas::new(3, 3));
                let mut calls = 0;
                loop {
                    let mut asked = false;
                    let done = r
                        .step(&idx, &faces, &mut cache, &mut || {
                            let first = !asked;
                            asked = true;
                            !first
                        })
                        .unwrap();
                    calls += 1;
                    if done {
                        break;
                    }
                    assert!(!r.done());
                    if calls % 4 != 1 {
                        continue;
                    }
                    let mut menu = app.clone();
                    menu.state.settings.ink = if app.state.settings.ink == Ink::Bold { Ink::Normal } else { Ink::Bold };
                    menu.state.page = present[(calls as usize) % present.len()];
                    let mpd = record(&idx, &pages, menu.page());
                    let mpd = mpd.as_deref().and_then(|b| PageData::parse(b).ok());
                    menu.render(&idx, mpd.as_ref(), &faces, &mut other, &mut cache).unwrap();
                }
                assert!(r.done() && r.key() == app.frame_key());
                assert!(r.canvas() == &want, "page {p}: drawn in {calls} steps, not as App::render draws it ({:?})", app.frame_key());
                // A step a glyph (two a call here), and the stages around them.
                let placed = glyphs.unwrap_or(0) as usize;
                assert!(calls >= 3 && (look_shows_all(&app) as usize * placed / 3) <= calls, "page {p}: only {calls} steps for {placed} glyphs");
                // Done stays done, and the canvas goes back for the next one.
                assert!(r.step(&idx, &faces, &mut cache, &mut || true).unwrap());
                assert_eq!(r.into_canvas().data.len(), want.data.len());
            }
        }

        // No record: the frame, ribbon and number, as App::render draws them.
        let app = App::new(Persisted { page: 9, ..Default::default() });
        let mut want = Canvas::new(480, 800);
        app.render(&idx, None, &faces, &mut want, &mut cache).unwrap();
        let mut r = PageRender::new(app, None, Canvas::new(480, 800));
        while !r.step(&idx, &faces, &mut cache, &mut || true).unwrap() {}
        assert!(r.canvas() == &want);
    }

    /// The original X4 has no room for a whole screen: it draws one strip
    /// of rows at a time, each a full render clipped to the strip. Every
    /// look of every page, and the menu, come out row for row the same.
    #[test]
    fn a_screen_drawn_in_strips_is_the_screen_drawn_whole() {
        let Some((idx_bytes, pages, dir)) = test_pack() else {
            std::eprintln!("out/pack missing: skipping");
            return;
        };
        let idx = PackIndex::parse(&idx_bytes).unwrap();
        let mut loader = Disk { dir: dir.clone(), paths: idx.fonts().map(|f| (f.id, f.path)).collect() };
        let mut fonts = FontStore::new(8);
        for id in quran_pack::SHARED_FONTS {
            fonts.ensure(id, true, &mut loader);
        }
        let present: Vec<u16> = (1..=quran_pack::PAGE_COUNT).filter(|&p| record(&idx, &pages, p).is_some()).collect();
        for &p in &present {
            fonts.ensure_page(p, &mut loader);
        }
        let faces = fonts.faces();
        let mut cache = GlyphCache::new(8 << 20);
        let mut apps: Vec<App> = Vec::new();
        for &p in &present {
            for look in looks() {
                let mut app = App::new(Persisted { page: p, ..Default::default() });
                look(&mut app);
                apps.push(app);
            }
        }
        let mut menu = App::new(Persisted { page: present[0], ..Default::default() });
        menu.screen = Screen::Menu { cursor: 1 };
        apps.push(menu);
        for app in apps {
            let rec = record(&idx, &pages, app.page());
            let pd = rec.as_deref().and_then(|b| PageData::parse(b).ok());
            let (w, h) = app.screen_size();
            let (w, h) = (w as usize, h as usize);
            let mut want = Canvas::new(w, h);
            app.render(&idx, pd.as_ref(), &faces, &mut want, &mut cache).unwrap();
            // Rows (37 at a time), columns (as the C3's panel strips land on
            // a portrait screen) and tiles.
            let mut strip = Canvas::strip(w, h, 0, 0, 0, 0);
            let windows = (0..h).step_by(37).map(|y| (0, w, y, y + 37)).chain((0..w).step_by(40).map(|x| (x, x + 40, 0, h))).chain((0..h).step_by(150).flat_map(|y| (0..w).step_by(130).map(move |x| (x, x + 130, y, y + 150))));
            for (x0, x1, y0, y1) in windows {
                strip.set_window(x0, x1, y0, y1);
                app.render(&idx, pd.as_ref(), &faces, &mut strip, &mut cache).unwrap();
                let ((sy0, sy1), (sx0, sx1)) = (strip.rows(), strip.columns());
                for y in sy0..sy1 {
                    for x in sx0..sx1 {
                        let (got, exp) = (strip.data[strip.index(x, y).unwrap()], want.data[y as usize * w + x as usize]);
                        assert!(got == exp, "page {} window {x0}..{x1} × {y0}..{y1}: ({x}, {y}) is {got}, drawn whole {exp} ({:?})", app.page(), app.frame_key());
                    }
                }
            }
        }
    }

    #[test]
    fn frame_keys_tell_every_look_apart() {
        let base = App::new(Persisted { page: 5, ..Default::default() });
        let mut seen = alloc::vec![base.frame_key()];
        for look in looks().into_iter().skip(1) {
            let mut a = base.clone();
            look(&mut a);
            let k = a.frame_key();
            assert!(!seen.contains(&k), "{k:?}");
            seen.push(k);
        }
        // A bookmark alone, and another page, change the key too.
        let mut a = base.clone();
        a.state.bookmarks = alloc::vec![5];
        assert_ne!(a.frame_key(), base.frame_key());
        let mut a = base.clone();
        a.state.page = 6;
        assert_ne!(a.frame_key(), base.frame_key());
        // What the screen does not show does not.
        let mut a = base.clone();
        a.state.settings.frame = Frame::Ornate;
        a.state.settings.sideways = Sideways::Left;
        a.caps.sideways = true;
        let mut b = a.clone();
        b.state.settings.frame = Frame::Plain;
        assert_eq!(a.frame_key(), b.frame_key(), "sideways screens have no frame");
        let mut b = base.clone();
        b.state.settings.brightness = 7;
        b.screen = Screen::Menu { cursor: 2 };
        assert_eq!(b.frame_key(), base.frame_key());
    }
}
