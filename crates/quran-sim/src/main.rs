//! Desktop simulator: drives `quran_core::app::App` in a 480×800 window with
//! the same pipeline as the device: bounded font store (current page font +
//! neighbours), glyph bitmap cache, layout → coverage → gray / 1-bit.
//!
//! Keys
//!   ← / →, PageDown / PageUp, Space / Backspace   next / previous (← is forward: RTL)
//!   ↑ / ↓ / Enter / Esc                            menu navigation
//!   M                                              open / close menu
//!   B                                              toggle bookmark
//!   0–9                                            go to page
//!   G                                              toggle gray / 1-bit (also in Settings)
//!   H                                              cycle full / half page
//!   S                                              save a screenshot to out/sim_shot.png
//!   T                                              cycle preview: 16 gray / X4 4-tone / X4 base pass
//!   [ / ]                                          X4: where gray starts (ink edge −/+ 8)
//!   Minus / Equal                                  X4: tone-curve gamma −/+ 0.05
//!   , / .                                          X4: tone-curve contrast −/+ 0.05
//!   F                                              X4: flash the B/W base before the gray pass
//!   D                                              X4: error diffusion / fixed band edges
//!   Z                                              sleep (clock or "sleeping"); any key wakes
//!
//! Wi-Fi is simulated (a few made-up networks; any password but `wrong`
//! joins), everything after it is real: the clock is set by NTP and the
//! update server's /v1/time, and updates are checked and downloaded from
//! the server (`--server`) and verified, but not installed.
//! Mouse: tap zones (left third = forward, right third = back, middle = menu),
//! list rows, keypad; drag horizontally to swipe. The window is square so a
//! sideways screen (800×480) shows upright in it too.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use clap::Parser;
use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};
use quran_core::app::{parse_networks, Action, App, Event, Persisted, Reply, Request, Screen, UpdateInfo, WifiConfig};
use quran_core::fontstore::{FontLoader, FontStore};
use quran_core::output::{planes_by, raw_planes, to_1bit, to_gray, tones_to_lum, GrayLevels, ToneBands, ToneCurve, ToneMethod};
use quran_core::{Canvas, GlyphCache};
use quran_pack::{PackIndex, PageData};

#[derive(Parser)]
#[command(name = "quran-sim")]
struct Cli {
    /// Pack directory (mirrors the microSD `/quran` folder). Defaults to
    /// `out/pack_all` when it exists, else `out/pack`.
    #[arg(long)]
    pack: Option<PathBuf>,
    /// State file (last page, bookmarks, settings); defaults to `<pack>/state.txt`.
    #[arg(long)]
    state: Option<PathBuf>,
    /// Open this page instead of the saved one.
    #[arg(long)]
    page: Option<u16>,
    /// Render one frame to this PNG and exit (headless check).
    #[arg(long)]
    screenshot: Option<PathBuf>,
    /// Glyph cache budget in KiB (the device uses PSRAM for this).
    #[arg(long, default_value_t = 2048)]
    cache_kib: usize,
    /// Render every UI screen to PNGs in this directory and exit.
    #[arg(long)]
    demo_screens: Option<PathBuf>,
    /// Apply these events before `--screenshot` (comma-separated:
    /// next, prev, menu, up, down, select, back, bookmark, 0-9, tap:X:Y,
    /// dtap:X:Y for a double tap), for testing.
    #[arg(long)]
    events: Option<String>,
    /// Gray-mode preview: `ideal` (16 gray), `x4` (4 tones as the panel
    /// shows them), `x4-base` (the B/W pass alone).
    #[arg(long, value_enum, default_value_t = Preview::X4)]
    preview: Preview,
    /// X4: ink amount where gray starts (0–255); dark and black split the rest.
    #[arg(long, default_value_t = 64)]
    gray_start: u8,
    /// X4: tone-curve gamma (CrossPoint uses no curve, i.e. 1.0).
    #[arg(long, default_value_t = 1.0)]
    x4_gamma: f32,
    /// X4: tone-curve contrast.
    #[arg(long, default_value_t = 1.0)]
    x4_contrast: f32,
    /// X4: quantize each pixel by the band edges instead of error diffusion
    /// (the device's `diffuse=0`).
    #[arg(long)]
    x4_bands: bool,
    /// X4: ink of the panel's light gray, in percent as the gray test reads
    /// it (`gray_light` in rahl.cfg).
    #[arg(long, default_value_t = 81)]
    gray_light: u32,
    /// X4: ink of the panel's dark gray, in percent (`gray_dark`).
    #[arg(long, default_value_t = 93)]
    gray_dark: u32,
    /// Offer the gray test screen in Settings (`gray_test=1` in rahl.cfg).
    #[arg(long)]
    gray_test: bool,
    /// Simulate the Kobo Mini panel (600×800) with its layout preset.
    #[arg(long)]
    kobo: bool,
    /// Simulate the Kobo Glo HD panel (1072×1448, 300 ppi) with its layout
    /// preset: a Kobo with a front light (brightness only).
    #[arg(long)]
    glohd: bool,
    /// X4: start in the sideways view, the device turned `left` or `right`
    /// (also a setting in the reader's Settings).
    #[arg(long)]
    sideways: Option<String>,
    /// Ink (0–255) of the surah header frame and the ayah rings; the layout
    /// preset's value when omitted.
    #[arg(long)]
    chrome_ink: Option<u8>,
    /// Draw ayah-end markers as the page font's own medallion instead of
    /// the ring.
    #[arg(long)]
    font_markers: bool,
    /// Update server for the time-zone guess and update checks.
    #[arg(long, default_value = rahl_net::DEFAULT_SERVER)]
    server: String,
    /// Device id the simulator checks updates for (default: kobo with
    /// --kobo, else x4pro).
    #[arg(long)]
    update_device: Option<String>,
    /// Start with the clock unset, as a device fresh from the box.
    #[arg(long)]
    clock_unset: bool,
}

/// How grayscale mode is shown on the desktop.
#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
enum Preview {
    Ideal,
    X4,
    X4Base,
}

impl Preview {
    fn next(self) -> Self {
        match self {
            Preview::Ideal => Preview::X4,
            Preview::X4 => Preview::X4Base,
            Preview::X4Base => Preview::Ideal,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Preview::Ideal => "16 gray",
            Preview::X4 => "X4 4-tone",
            Preview::X4Base => "X4 base pass",
        }
    }
}

/// Loads font files from the pack directory on demand (the device reads the
/// same paths from the microSD card).
struct DiskLoader {
    dir: PathBuf,
    paths: Vec<(u16, String)>,
    pub reads: usize,
}

impl FontLoader for DiskLoader {
    fn load(&mut self, font_id: u16) -> Option<Vec<u8>> {
        let path = self.paths.iter().find(|(id, _)| *id == font_id)?.1.clone();
        self.reads += 1;
        fs::read(self.dir.join(path)).ok()
    }
}

struct Sim {
    idx_bytes: Vec<u8>,
    pages_bin: Vec<u8>,
    fonts: FontStore,
    loader: DiskLoader,
    cache: GlyphCache,
    app: App,
    state_path: PathBuf,
    canvas: Canvas,
    curve: ToneCurve,
    threshold: u8,
    preview: Preview,
    /// Tone curve and bands for the X4 4-tone path.
    x4_curve: ToneCurve,
    bands: ToneBands,
    method: ToneMethod,
    levels: GrayLevels,
    /// B/W base of the last X4 render (shown briefly on page turns).
    last_base: Option<Vec<u8>>,
    wifi_path: PathBuf,
    net: SimNet,
}

/// The simulator's stand-in for the device's network side.
struct SimNet {
    client: rahl_net::Client,
    device: String,
    /// The host clock counts as "set" once a sync succeeded (or from the start).
    clock_set: bool,
    /// The release the last check found.
    manifest: Option<rahl_ota::Manifest>,
}

fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Sim {
    /// Keep the current page font and its neighbours resident, like the device.
    fn ensure_fonts(&mut self) {
        let p = self.app.page();
        for id in quran_pack::SHARED_FONTS {
            self.fonts.ensure(id, true, &mut self.loader);
        }
        self.fonts.ensure_page(p, &mut self.loader);
        if p < quran_pack::PAGE_COUNT {
            self.fonts.ensure_page(p + 1, &mut self.loader);
        }
        if p > 1 {
            self.fonts.ensure_page(p - 1, &mut self.loader);
        }
    }

    /// Render the current screen; returns luminance pixels and the time taken.
    fn render(&mut self) -> Result<(Vec<u8>, f64)> {
        self.ensure_fonts();
        // The khatam ending's ayah, from ayahs.bin.
        if let Some((ayah, loc)) = self.app.wanted_ayah(&PackIndex::parse(&self.idx_bytes)?) {
            let bin = std::fs::read(self.loader.dir.join("ayahs.bin")).unwrap_or_default();
            self.app.give_ayah(ayah, bin.get(loc.offset as usize..(loc.offset + loc.len) as usize).unwrap_or(&[]));
        }
        let t0 = Instant::now();
        // Borrow the pack bytes and fonts immutably, canvas/cache mutably.
        let Sim { idx_bytes, pages_bin, fonts, cache, app, canvas, .. } = self;
        let idx = PackIndex::parse(idx_bytes)?;
        let page = idx
            .page_loc(app.page())
            .ok()
            .filter(|l| l.len > 0)
            .and_then(|l| PageData::parse(&pages_bin[l.offset as usize..(l.offset + l.len) as usize]).ok());
        let faces = fonts.faces();
        let (sw, sh) = app.screen_size();
        if (canvas.width, canvas.height) != (sw as usize, sh as usize) {
            canvas.width = sw as usize;
            canvas.height = sh as usize;
            canvas.data.resize(canvas.width * canvas.height, 0);
        }
        app.render(&idx, page.as_ref(), &faces, canvas, cache)?;
        // Ink setting (normal / dark / bold), as `output::finish` does on the
        // device (Bold's thicker glyphs came from the cache).
        let ink = self.app.state.settings.ink;
        let dark = self.app.state.settings.dark;
        let curve = self.curve.with_ink(ink).with_dark(dark);
        self.last_base = None;
        let lum = if self.app.raw_tones() {
            // The gray test is drawn in exact tones, as the X4 shows it.
            tones_to_lum(&raw_planes(&self.canvas).tones(), &self.levels)
        } else if self.app.state.settings.onebit {
            to_1bit(&self.canvas, &curve, self.threshold)
        } else if self.preview == Preview::Ideal {
            to_gray(&self.canvas, &curve, 16)
        } else {
            // Go through the real panel buffers so the preview shows exactly
            // what the device would receive.
            let planes = planes_by(&self.canvas, &self.x4_curve.with_ink(ink).with_dark(dark), &self.bands, &self.levels, self.method);
            let base = planes.base_lum();
            if self.preview == Preview::X4Base {
                base
            } else {
                self.last_base = Some(base);
                tones_to_lum(&planes.tones(), &self.levels)
            }
        };
        Ok((lum, t0.elapsed().as_secs_f64() * 1e3))
    }

    fn save_state(&mut self) {
        if let Err(e) = fs::write(&self.state_path, self.app.state.to_text()) {
            eprintln!("could not save state: {e}");
        }
        if self.app.take_wifi_dirty() {
            if let Err(e) = fs::write(&self.wifi_path, self.app.wifi.to_text()) {
                eprintln!("could not save wifi.txt: {e}");
            }
        }
    }

    /// Do one request the app made; `progress` redraws while downloading.
    fn execute(&mut self, req: Request, progress: &mut dyn FnMut(&mut Sim, u64, u64)) -> Reply {
        match req {
            Request::Scan => {
                std::thread::sleep(std::time::Duration::from_millis(600));
                Reply::Networks(parse_networks("-48\t1\tHome-5G\n-63\t0\tMasjid Guest\n-71\t1\tOffice\n-84\t1\tNeighbour\n"))
            }
            Request::Join => {
                std::thread::sleep(std::time::Duration::from_millis(800));
                if self.app.join_target().password == "wrong" {
                    Reply::Failed("The network did not accept the password.".into())
                } else {
                    Reply::Joined
                }
            }
            Request::SyncTime => match rahl_net::sync_time(&self.net.client, true) {
                Ok((ms, source, st)) => {
                    eprintln!("clock: {ms} ms from {source:?}, zone {:?}", st.as_ref().and_then(|s| s.tz.clone()));
                    self.net.clock_set = true;
                    let zone = st.and_then(|s| Some((s.tz?, s.posix?)));
                    Reply::Time { utc: ms / 1000, zone }
                }
                Err(e) => Reply::Failed(format!("Could not reach a time server: {e}")),
            },
            Request::CheckUpdate => match rahl_net::latest(&self.net.client, &self.net.device, rahl_ota::CHANNEL_STABLE, rahl_ota::BUILD, &[]) {
                Ok(m) => {
                    let pack = PackIndex::parse(&self.idx_bytes).map(|i| i.version()).unwrap_or(0);
                    let info = match rahl_ota::verdict(&m, &self.net.device, rahl_ota::CHANNEL_STABLE, rahl_ota::BUILD, pack) {
                        rahl_ota::Verdict::Newer => UpdateInfo::Available { build: m.build, version: m.version.clone(), size: m.size, notes: m.notes.clone() },
                        rahl_ota::Verdict::NeedsPack { min, max } => UpdateInfo::NeedsPack { version: m.version.clone(), min, max },
                        rahl_ota::Verdict::UpToDate => UpdateInfo::UpToDate,
                        rahl_ota::Verdict::Mismatch => return Reply::Failed("The server sent a release for another device.".into()),
                    };
                    self.net.manifest = Some(m);
                    Reply::Update(info)
                }
                Err(e) => Reply::Failed(format!("{e}")),
            },
            Request::Install => {
                let Some(m) = self.net.manifest.clone() else { return Reply::Failed("Check for updates first.".into()) };
                let dir = PathBuf::from("out/sim_update");
                let _ = fs::create_dir_all(&dir);
                let mut data = Vec::new();
                let mut last = Instant::now();
                let client = self.net.client.clone();
                let r = rahl_net::download(&client, &m, |chunk| {
                    data.extend_from_slice(chunk);
                    Ok(())
                }, |done, total| {
                    if last.elapsed().as_millis() > 300 {
                        last = Instant::now();
                        progress(self, done, total);
                    }
                    true
                });
                match r {
                    Ok(()) => {
                        let path = dir.join(&m.file);
                        let _ = fs::write(&path, &data);
                        Reply::Failed(format!("Simulator: build {} downloaded and verified ({} KB, {}); not installed.", m.build, m.size / 1024, path.display()))
                    }
                    Err(e) => Reply::Failed(format!("{e}")),
                }
            }
        }
    }

    fn has_page(&self, page: u16) -> bool {
        PackIndex::parse(&self.idx_bytes).ok().and_then(|i| i.page_loc(page).ok()).map(|l| l.len > 0).unwrap_or(false)
    }

    /// Development packs hold a subset of pages: after a page turn, continue
    /// in the same direction to the nearest page that exists.
    /// A turn that finds no page stays where it was, sideways third
    /// included (the turn reset it on the way).
    fn skip_missing(&mut self, before: u16, third: u8) {
        let now = self.app.page();
        if now == before || self.has_page(now) {
            return;
        }
        let dir: i32 = if now > before { 1 } else { -1 };
        let mut p = now as i32;
        while (1..=quran_pack::PAGE_COUNT as i32).contains(&p) && !self.has_page(p as u16) {
            p += dir;
        }
        if (1..=quran_pack::PAGE_COUNT as i32).contains(&p) {
            self.app.state.page = p as u16;
        } else {
            self.app.state.page = before;
            self.app.state.settings.third = third;
        }
    }

    /// Apply an event as a device would (keypad taps on Go to page, word
    /// taps while listening); true when the screen must be drawn again.
    fn handle(&mut self, ev: Event) -> bool {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        self.app.entropy = self.app.entropy.rotate_left(7) ^ nanos;
        // The page's fonts, for a listening session's word taps: events may
        // come before any render.
        if self.app.wants_words() {
            self.ensure_fonts();
        }
        let (before, third) = (self.app.page(), self.app.state.settings.third);
        let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
        // Keypad taps on the go-to-page screen become digit events.
        let ev = match (ev, &self.app.screen) {
            (Event::Tap { x, y }, Screen::GoToPage { .. }) => self.app.keypad_event(x, y).unwrap_or(ev),
            _ => ev,
        };
        self.app.now = self.net.clock_set.then(now_unix);
        let page = idx
            .page_loc(self.app.page())
            .ok()
            .filter(|l| l.len > 0)
            .and_then(|l| PageData::parse(&self.pages_bin[l.offset as usize..(l.offset + l.len) as usize]).ok());
        // A listening session marks words: a tap on one becomes Word.
        let ev = match (ev, &page) {
            (Event::Tap { x, y }, Some(pd)) if self.app.wants_words() => self.app.word_at(pd, &self.fonts.faces(), x, y).unwrap_or(ev),
            _ => ev,
        };
        let action = self.app.handle_page(ev, &idx, page.as_ref());
        self.skip_missing(before, third);
        self.act(action)
    }

    fn act(&mut self, action: Action) -> bool {
        match action {
            Action::None => false,
            Action::Redraw { .. } => true,
            Action::Save => {
                self.save_state();
                true
            }
        }
    }

    /// The sleep screen: the reading progress or the clock when chosen
    /// (and set), else a notice.
    fn sleep_screen(&mut self) -> Vec<u8> {
        self.app.now = self.net.clock_set.then(now_unix);
        let (w, h) = (self.app.cfg.width as usize, self.app.cfg.height as usize);
        let mut c = Canvas::new(w, h);
        if self.app.sleep_progress() {
            let idx = PackIndex::parse(&self.idx_bytes).expect("validated");
            if self.app.draw_sleep_progress(&idx, &mut c) {
                use quran_core::progress::face;
                self.canvas = Canvas::new(w, h);
                return if self.preview == Preview::Ideal || w == 600 { face::gray16(&c) } else { tones_to_lum(&face::planes(&c).tones(), &self.levels) };
            }
        }
        if self.app.sleep_clock() {
            if let (Some(a), Some(now)) = (quran_core::clock::assets::embedded(), self.app.now) {
                let l = self.app.clock_layout();
                quran_core::clock::draw(&mut c, &a, &self.app.clock_face(now, Some(82)), &l);
                self.canvas = Canvas::new(w, h);
                return if self.preview == Preview::Ideal || w == 600 {
                    to_gray(&c, &ToneCurve::default(), 16)
                } else {
                    tones_to_lum(&quran_core::clock::planes(&c, &l).tones(), &self.levels)
                };
            }
        }
        quran_core::uifont::draw_text_centered(&mut c, "SLEEPING (HADITH CARD)", w as i32 / 2, h as i32 / 2, 3, 255);
        self.canvas = Canvas::new(w, h);
        to_gray(&c, &ToneCurve::default(), 16)
    }
}

fn tone_label(method: ToneMethod, bands: &ToneBands) -> String {
    match method {
        ToneMethod::Diffuse => "diffusion".to_string(),
        ToneMethod::Bands => format!("bands {:?}", bands.edges),
    }
}

fn save_png(path: &Path, w: usize, h: usize, lum: Vec<u8>) -> Result<()> {
    image::GrayImage::from_raw(w as u32, h as u32, lum).context("image size")?.save(path)?;
    Ok(())
}

/// Open the pack and run: the demo screens or a screenshot when asked,
/// else the simulator's window.
fn main() -> Result<()> {
    let mut cli = Cli::parse();
    let pack_dir = cli.pack.take().unwrap_or_else(|| {
        let full = PathBuf::from("out/pack_all");
        if full.join("pack.idx").exists() { full } else { PathBuf::from("out/pack") }
    });
    let idx_bytes = fs::read(pack_dir.join("pack.idx")).with_context(|| format!("reading {}/pack.idx", pack_dir.display()))?;
    let pages_bin = fs::read(pack_dir.join("pages.bin"))?;
    let idx = PackIndex::parse(&idx_bytes)?;
    let paths: Vec<(u16, String)> = idx.fonts().map(|f| (f.id, f.path)).collect();
    let state_path = cli.state.unwrap_or_else(|| pack_dir.join("state.txt"));
    let mut state = fs::read_to_string(&state_path).map(|t| Persisted::from_text(&t)).unwrap_or_default();
    if let Some(p) = cli.page {
        state.page = p;
        // A jump starts at the top of the page (as the reader's go-to does).
        state.settings.third = 0;
    }
    // Fall back to the first page that is actually in the pack, from its top.
    if idx.page_loc(state.page).map(|l| l.len == 0).unwrap_or(true) {
        state.page = (1..=quran_pack::PAGE_COUNT).find(|&p| idx.page_loc(p).map(|l| l.len > 0).unwrap_or(false)).context("pack has no pages")?;
        state.settings.third = 0;
    }
    // The Glo HD is a Kobo: same build, same update channel.
    cli.kobo |= cli.glohd;
    let (w, h) = if cli.glohd {
        (1072usize, 1448usize)
    } else if cli.kobo {
        (600usize, 800usize)
    } else {
        (480usize, 800usize)
    };
    let wifi_path = state_path.with_file_name("wifi.txt");
    let wifi = fs::read_to_string(&wifi_path).map(|t| WifiConfig::from_text(&t)).unwrap_or_default();
    let device = cli.update_device.clone().unwrap_or_else(|| if cli.kobo { rahl_ota::DEVICE_KOBO.into() } else { rahl_ota::DEVICE_X4PRO.into() });
    let client = rahl_net::Client::new(&cli.server, &format!("rahl-sim/{}", rahl_ota::VERSION)).context("bad --server URL")?;
    let mut sim = Sim {
        idx_bytes,
        pages_bin,
        fonts: FontStore::new(4),
        loader: DiskLoader { dir: pack_dir.clone(), paths, reads: 0 },
        cache: GlyphCache::new(cli.cache_kib * 1024),
        app: App::new(state),
        state_path,
        canvas: Canvas::new(w, h),
        curve: ToneCurve::default(),
        threshold: 110,
        preview: cli.preview,
        x4_curve: ToneCurve { gamma: cli.x4_gamma, contrast: cli.x4_contrast, dark: false },
        bands: ToneBands::from_gray_start(cli.gray_start),
        method: if cli.x4_bands { ToneMethod::Bands } else { ToneMethod::Diffuse },
        levels: GrayLevels::from_percent(cli.gray_light, cli.gray_dark),
        last_base: None,
        wifi_path,
        net: SimNet { client, device, clock_set: !cli.clock_unset, manifest: None },
    };
    sim.app.wifi = wifi;
    sim.app.firmware = (rahl_ota::VERSION, rahl_ota::BUILD);
    sim.app.caps.wifi = true;
    sim.app.caps.gray_test = cli.gray_test;
    sim.app.caps.clock = true;
    sim.app.battery = Some(82);
    if cli.kobo {
        sim.app.cfg = if cli.glohd { quran_core::LayoutConfig::kobo_glohd() } else { quran_core::LayoutConfig::kobo_mini() };
        sim.app.caps.frontlight = cli.glohd;
        sim.app.caps.warmth = false;
        sim.app.caps.reflow = false;
        sim.app.caps.sideways = false;
    }
    if !cli.kobo {
        sim.app.caps.sideways = true;
    }
    match cli.sideways.as_deref() {
        Some("left") => sim.app.state.settings.sideways = quran_core::app::Sideways::Left,
        Some("right") => sim.app.state.settings.sideways = quran_core::app::Sideways::Right,
        Some(other) => anyhow::bail!("--sideways takes left or right, not {other}"),
        None => {}
    }
    if let Some(ink) = cli.chrome_ink {
        sim.app.cfg.chrome_ink = ink;
    }
    if cli.font_markers {
        sim.app.cfg.marker = quran_core::layout::MarkerStyle::Font;
    }

    if let Some(dir) = cli.demo_screens {
        fs::create_dir_all(&dir)?;
        let page = sim.app.page();
        sim.app.state.bookmarks = vec![1, page, 604];
        sim.app.state.places = vec![440, 293, 45, 576, 3];
        let screens: Vec<(&str, Screen)> = vec![
            ("reading", Screen::Reading),
            ("menu", Screen::Menu { cursor: 0 }),
            ("goto", Screen::GoToPage { digits: "12".into() }),
            ("surahs", Screen::SurahList { cursor: 3 }),
            ("juzs", Screen::JuzList { cursor: 0 }),
            ("bookmarks", Screen::Bookmarks { cursor: 1 }),
            ("settings", Screen::Settings { cursor: 2 }),
            ("clock_settings", Screen::ClockSettings { cursor: 3 }),
            ("zones", Screen::Zones { cursor: 0 }),
            ("network", Screen::Network { cursor: 0 }),
            ("wifi_list", Screen::WifiList { networks: parse_networks("-48\t1\tHome-5G\n-63\t0\tMasjid Guest\n-71\t1\tOffice\n-84\t1\tNeighbour\n"), cursor: 0 }),
            ("keyboard", Screen::Keyboard(quran_core::app::Keyboard::new(quran_core::app::KeyboardPurpose::Password { ssid: "Home-5G".into() }, "salaam123".into()))),
            ("working", Screen::Working { request: Request::Install, progress: Some((412_000, 1_253_000)) }),
            ("notice", Screen::Notice { title: "Wi-Fi".into(), lines: vec!["Connected to Home-5G.".into(), "The clock is set: 10:42 PM, Friday 30 October.".into()], back: Box::new(Screen::Reading) }),
            ("confirm", Screen::Confirm { title: "Install 0.2.61?".into(), lines: vec!["Wi-Fi updates and a clock on the sleep screen.".into(), "The reader downloads the update, checks its signature and restarts into it. Keep it charged.".into()], action: quran_core::app::Confirm::Install, back: Box::new(Screen::Reading) }),
            ("clock_preview", Screen::ClockPreview),
            ("progress", Screen::Progress { cursor: 0 }),
            ("goal", Screen::Goal { cursor: 7 }),
            ("progress_view", Screen::ProgressView { celebrate: false }),
            ("gray_test", Screen::GrayTest),
            ("hifz", Screen::Hifz { cursor: 0 }),
            ("hifz_map", Screen::HifzMap),
            ("hifz_surahs", Screen::HifzSurahs { cursor: 0, juz: 0 }),
            ("hifz_item", Screen::HifzItem { surah: 112, from: 1, cursor: 0 }),
            ("hifz_lesson", Screen::HifzLesson { surah: 104, from: 1, to: 3, cursor: 0 }),
            ("hifz_lesson_surah", Screen::HifzLessonPick { surah: 104, from: 1, to: 3, field: 0, cursor: 10 }),
            ("hifz_lesson_ayah", Screen::HifzLessonPick { surah: 2, from: 1, to: 3, field: 1, cursor: 100 }),
            ("hifz_goal", Screen::HifzGoal { cursor: 0 }),
            ("hifz_known", Screen::HifzKnown { cursor: 0, picked: (1 << 29) | (1 << 28), setup: false }),
            ("hifz_celebrate", Screen::HifzCelebrate { surah: 105, from: 1, day_done: false }),
            ("hifz_done", Screen::HifzDone),
            ("hifz_rewards", Screen::HifzRewards { cursor: 0 }),
            ("hifz_setup_set", Screen::HifzSetup { step: 0, cursor: 0 }),
            ("hifz_setup_finish", Screen::HifzSetup { step: 2, cursor: 2 }),
            ("hifz_setup_done", Screen::HifzSetup { step: 6, cursor: 0 }),
            ("hifz_target", Screen::HifzTarget { step: 0, cursor: 2, pick: 0 }),
            ("hifz_target_when", Screen::HifzTarget { step: 1, cursor: 1, pick: 2 }),
        ];
        sim.app.now = Some(now_unix());
        let catalog = quran_core::hifz::Catalog::from_pack(&PackIndex::parse(&sim.idx_bytes)?);
        sim.app.state.hifz = demo_hifz(&catalog, sim.app.today().unwrap_or(20_400));
        for (name, screen) in screens {
            sim.app.screen = screen;
            let (lum, ms) = sim.render()?;
            save_png(&dir.join(format!("{name}.png")), sim.canvas.width, sim.canvas.height, lum)?;
            eprintln!("{name}: {ms:.2} ms");
        }
        // The page with the header's bar on the daily goal, three pages in.
        let today = sim.app.today();
        sim.app.state.settings.header_progress = quran_core::app::HeaderProgress::Goal;
        sim.app.state.progress.goal = 5;
        sim.app.state.progress.start_khatam(page, today);
        for p in page..page + 3 {
            sim.app.state.progress.read(p, today);
        }
        sim.app.screen = Screen::Reading;
        let (lum, _) = sim.render()?;
        save_png(&dir.join("reading_goal.png"), sim.canvas.width, sim.canvas.height, lum)?;
        return Ok(());
    }

    if let Some(path) = cli.screenshot {
        for name in cli.events.as_deref().unwrap_or("").split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let ev = match name {
                "next" => Event::Next,
                "prev" => Event::Prev,
                "menu" => Event::Menu,
                "up" => Event::Up,
                "down" => Event::Down,
                "select" => Event::Select,
                "back" => Event::Back,
                "bookmark" => Event::Bookmark,
                // tap:X:Y and dtap:X:Y (a double tap) in screen pixels.
                t if t.starts_with("tap:") || t.starts_with("dtap:") => {
                    let v: Vec<u16> = t.split(':').skip(1).filter_map(|n| n.parse().ok()).collect();
                    let [x, y] = v[..] else { anyhow::bail!("{t}: want tap:X:Y") };
                    if t.starts_with('d') { Event::DoubleTap { x, y } } else { Event::Tap { x, y } }
                }
                d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => Event::Digit(d.as_bytes()[0] - b'0'),
                other => anyhow::bail!("unknown event {other}"),
            };
            sim.handle(ev);
            eprintln!("after {name}: page {} screen {:?}", sim.app.page(), sim.app.screen);
        }
        let (lum, ms) = sim.render()?;
        save_png(&path, sim.canvas.width, sim.canvas.height, lum.clone())?;
        eprintln!("page {} rendered in {ms:.2} ms (cache {} glyphs, {} KiB) → {}", sim.app.page(), sim.cache.len(), sim.cache.used_bytes() / 1024, path.display());
        // Stage breakdown with a warm cache, to estimate device cost.
        let (lum2, ms2) = sim.render()?;
        debug_assert_eq!(lum, lum2);
        let idx = PackIndex::parse(&sim.idx_bytes)?;
        if let Some(loc) = idx.page_loc(sim.app.page()).ok().filter(|l| l.len > 0) {
            let pd = PageData::parse(&sim.pages_bin[loc.offset as usize..(loc.offset + loc.len) as usize])?;
            let faces = sim.fonts.faces();
            let cfg = sim.app.layout_config();
            let t = Instant::now();
            let layout = quran_core::layout_page(&pd, &faces, &cfg)?;
            let t_layout = t.elapsed().as_secs_f64() * 1e3;
            sim.canvas.clear();
            let t = Instant::now();
            layout.draw_cached(&faces, &mut sim.canvas, &mut sim.cache);
            let t_blit = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            let _ = to_gray(&sim.canvas, &sim.curve, 16);
            let t_out = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            let planes = planes_by(&sim.canvas, &sim.x4_curve.with_dark(sim.app.state.settings.dark), &sim.bands, &sim.levels, sim.method);
            let t_planes = t.elapsed().as_secs_f64() * 1e3;
            let tones = planes.tones();
            let mut hist = [0usize; 4];
            tones.iter().for_each(|&t| hist[t as usize] += 1);
            eprintln!("warm render {ms2:.2} ms: layout {t_layout:.2} ms, cached blit {t_blit:.2} ms, output stage {t_out:.2} ms, X4 planes {t_planes:.2} ms, cache hits {} misses {}", sim.cache.hits, sim.cache.misses);
            eprintln!("X4 tones ({}): white {} light {} dark {} black {}", tone_label(sim.method, &sim.bands), hist[0], hist[1], hist[2], hist[3]);
        }
        return Ok(());
    }

    // Square, so the sideways screen (800×480) fits as well as the portrait one.
    let side = w.max(h);
    let mut win = Window::new("Raḥl", side, side, WindowOptions::default())?;
    win.set_target_fps(60);
    let mut frame = vec![0u32; side * side];
    // Clicks on the page wait a moment for a second one (double click =
    // double tap: magnify a line).
    let mut taps = quran_core::TapGate::default();
    let mut anim_due: Option<Instant> = None;
    let started = Instant::now();
    let clock_ms = || started.elapsed().as_millis() as u32;
    // Draw a w×h luminance screen at the window's top-left, gray around it.
    let blit = |frame: &mut [u32], lum: &[u8], sw: usize, sh: usize| {
        frame.fill(0x0040_4040);
        for y in 0..sh {
            for x in 0..sw {
                let l = lum[y * sw + x];
                frame[y * side + x] = u32::from_be_bytes([0, l, l, l]);
            }
        }
    };
    let mut dirty = true;
    let mut last_ms = 0.0;
    let mut drag_start: Option<(f32, f32)> = None;
    // The mouse button as it was last frame: a drag is decided at the press.
    let mut was_down = false;
    let mut shots = 0;
    let mut flash_base = true;
    // Only page turns flash the base (menus and tuning redraw directly).
    let mut page_turned = false;
    // Asleep: the minute the sleep screen was drawn for.
    let mut asleep: Option<i64> = None;

    while win.is_open() {
        if let Some(minute) = asleep {
            // Any key or click wakes; the clock is redrawn when the minute turns.
            let woke = !win.get_keys_pressed(KeyRepeat::No).is_empty() || (win.get_mouse_down(MouseButton::Left) && !was_down);
            was_down = win.get_mouse_down(MouseButton::Left);
            if woke {
                asleep = None;
                dirty = true;
            } else if now_unix() / 60 != minute {
                let lum = sim.sleep_screen();
                let (cw, ch) = (sim.app.cfg.width as usize, sim.app.cfg.height as usize);
                blit(&mut frame, &lum, cw, ch);
                asleep = Some(now_unix() / 60);
            }
            win.set_title("Raḥl — asleep (any key wakes)");
            win.update_with_buffer(&frame, side, side)?;
            continue;
        }
        for k in win.get_keys_pressed(KeyRepeat::Yes) {
            let ev = match k {
                Key::Left | Key::PageDown | Key::Space => Some(Event::Next),
                Key::Right | Key::PageUp | Key::Backspace => Some(Event::Prev),
                Key::Up => Some(Event::Up),
                Key::Down => Some(Event::Down),
                Key::Enter => Some(Event::Select),
                Key::Escape => Some(Event::Back),
                Key::M => Some(Event::Menu),
                Key::B => Some(Event::Bookmark),
                Key::Key0 | Key::NumPad0 => Some(Event::Digit(0)),
                Key::Key1 | Key::NumPad1 => Some(Event::Digit(1)),
                Key::Key2 | Key::NumPad2 => Some(Event::Digit(2)),
                Key::Key3 | Key::NumPad3 => Some(Event::Digit(3)),
                Key::Key4 | Key::NumPad4 => Some(Event::Digit(4)),
                Key::Key5 | Key::NumPad5 => Some(Event::Digit(5)),
                Key::Key6 | Key::NumPad6 => Some(Event::Digit(6)),
                Key::Key7 | Key::NumPad7 => Some(Event::Digit(7)),
                Key::Key8 | Key::NumPad8 => Some(Event::Digit(8)),
                Key::Key9 | Key::NumPad9 => Some(Event::Digit(9)),
                Key::G => {
                    sim.app.state.settings.onebit = !sim.app.state.settings.onebit;
                    sim.save_state();
                    dirty = true;
                    None
                }
                Key::H => {
                    use quran_core::app::View;
                    sim.app.state.settings.view = match sim.app.state.settings.view {
                        View::Full => View::TopHalf,
                        View::TopHalf => View::BottomHalf,
                        View::BottomHalf => View::Full,
                    };
                    sim.save_state();
                    dirty = true;
                    None
                }
                Key::T => {
                    sim.preview = sim.preview.next();
                    dirty = true;
                    None
                }
                Key::LeftBracket | Key::RightBracket => {
                    let d: i16 = if k == Key::LeftBracket { -8 } else { 8 };
                    let start = (sim.bands.edges[0] as i16 + d).clamp(8, 248) as u8;
                    sim.bands = ToneBands::from_gray_start(start);
                    dirty = true;
                    None
                }
                Key::Minus | Key::Equal => {
                    let d = if k == Key::Minus { -0.05 } else { 0.05 };
                    sim.x4_curve.gamma = (sim.x4_curve.gamma + d).clamp(0.3, 2.5);
                    dirty = true;
                    None
                }
                Key::Comma | Key::Period => {
                    let d = if k == Key::Comma { -0.05 } else { 0.05 };
                    sim.x4_curve.contrast = (sim.x4_curve.contrast + d).clamp(0.5, 3.0);
                    dirty = true;
                    None
                }
                Key::F => {
                    flash_base = !flash_base;
                    None
                }
                Key::D => {
                    sim.method = match sim.method {
                        ToneMethod::Diffuse => ToneMethod::Bands,
                        ToneMethod::Bands => ToneMethod::Diffuse,
                    };
                    dirty = true;
                    None
                }
                Key::Z => {
                    let lum = sim.sleep_screen();
                    let (cw, ch) = (sim.app.cfg.width as usize, sim.app.cfg.height as usize);
                    blit(&mut frame, &lum, cw, ch);
                    asleep = Some(now_unix() / 60);
                    None
                }
                Key::S => {
                    shots += 1;
                    let path = PathBuf::from(format!("out/sim_shot{shots}.png"));
                    let (lum, _) = sim.render()?;
                    save_png(&path, sim.canvas.width, sim.canvas.height, lum)?;
                    eprintln!("saved {}", path.display());
                    None
                }
                _ => None,
            };
            if let Some(ev) = ev {
                let before = sim.app.page();
                dirty |= sim.handle(ev);
                page_turned |= sim.app.page() != before;
            }
        }

        // Mouse: press/release → tap, horizontal swipe or vertical scroll.
        let down = win.get_mouse_down(MouseButton::Left);
        let pos = win.get_mouse_pos(MouseMode::Clamp);
        let pressed = down && !was_down;
        was_down = down;
        match (down, drag_start, pos) {
            // Only a press on the screen (the window is square, the screen
            // may not be): one in the gray margin is ignored until release,
            // even if it then moves onto the screen.
            (true, None, Some(p)) if pressed && (p.0 as usize) < sim.canvas.width && (p.1 as usize) < sim.canvas.height => drag_start = Some(p),
            (false, Some((sx, sy)), Some((x, y))) => {
                drag_start = None;
                let dx = x - sx;
                let dy = y - sy;
                // Same thresholds as the Kobo frontend: width/8 and height/10.
                let (cw, ch) = (sim.canvas.width, sim.canvas.height);
                let ev = if dx.abs() > (cw / 8) as f32 && dy.abs() < dx.abs() {
                    Event::Swipe { dx: dx as i16 }
                } else if dy.abs() > (ch / 10) as f32 && dx.abs() < dy.abs() {
                    Event::Scroll { forward: dy < 0.0 }
                } else {
                    Event::Tap { x: x as u16, y: y as u16 }
                };
                for ev in taps.feed(ev, clock_ms(), sim.app.holds_taps()).into_iter().flatten() {
                    let before = sim.app.page();
                    dirty |= sim.handle(ev);
                    page_turned |= sim.app.page() != before;
                }
            }
            _ => {}
        }
        // A tap that waited for a second one and got none.
        if let Some(ev) = taps.poll(clock_ms()) {
            let before = sim.app.page();
            dirty |= sim.handle(ev);
            page_turned |= sim.app.page() != before;
        }
        // An animating screen (the khatam ending): the next frame once due,
        // with a pause standing in for the panel's refresh.
        match (sim.app.frame_delay(), anim_due) {
            (None, _) => anim_due = None,
            (Some(ms), None) if !dirty => anim_due = Some(Instant::now() + std::time::Duration::from_millis(ms as u64 + 400)),
            _ => {}
        }
        if anim_due.is_some_and(|d| Instant::now() >= d) {
            anim_due = None;
            sim.app.animate();
            dirty = true;
        }

        // Work the app asked for: show its "working" screen, do it, answer.
        if !dirty {
            if let Some(req) = sim.app.take_request() {
                let mut redraw = |sim: &mut Sim, done: u64, total: u64| {
                    sim.app.reply(Reply::Progress { done, total });
                    if let Ok((lum, _)) = sim.render() {
                        let (cw, ch) = (sim.canvas.width, sim.canvas.height);
                        blit(&mut frame, &lum, cw, ch);
                        let _ = win.update_with_buffer(&frame, side, side);
                    }
                };
                let reply = sim.execute(req, &mut redraw);
                sim.app.now = sim.net.clock_set.then(now_unix);
                let action = sim.app.reply(reply);
                dirty |= sim.act(action) || true;
            }
        }

        if dirty {
            let (lum, ms) = sim.render()?;
            last_ms = ms;
            // Mimic the panel: B/W base first, gray pass a moment later.
            let (cw, ch) = (sim.canvas.width, sim.canvas.height);
            if let (true, true, Some(base)) = (flash_base, page_turned, sim.last_base.as_ref()) {
                blit(&mut frame, base, cw, ch);
                win.update_with_buffer(&frame, side, side)?;
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            page_turned = false;
            blit(&mut frame, &lum, cw, ch);
            dirty = false;
        }
        let mode = if sim.app.state.settings.onebit {
            "1-bit".to_string()
        } else if sim.preview == Preview::Ideal {
            sim.preview.label().to_string()
        } else {
            format!(
                "{} ({}, γ {:.2}, contrast {:.2}{})",
                sim.preview.label(),
                tone_label(sim.method, &sim.bands),
                sim.x4_curve.gamma,
                sim.x4_curve.contrast,
                if flash_base { ", flash" } else { "" }
            )
        };
        win.set_title(&format!(
            "Raḥl — page {} — {} — {:.1} ms — cache {} glyphs / {} KiB — fonts {:?}",
            sim.app.page(),
            mode,
            last_ms,
            sim.cache.len(),
            sim.cache.used_bytes() / 1024,
            sim.fonts.loaded_ids().collect::<Vec<_>>(),
        ));
        win.update_with_buffer(&frame, side, side)?;
    }
    sim.save_state();
    Ok(())
}

/// A learner part way up Juz Amma, for the demo screens: An-Nas to Al-Fil
/// memorized at different freshness, Al-Humazah ready to be heard, a lesson
/// in Al-Asr, a goal and two rewards.
pub fn demo_hifz(cat: &quran_core::hifz::Catalog, today: i32) -> quran_core::hifz::Hifz {
    use quran_core::hifz::{Grade, Hifz, Reward, WordRef};
    let mut h = Hifz { goal: Some((today - 40, today + 140)), name: "Yusuf".into(), ..Hifz::default() };
    let part = |s: u8| *cat.containing(s, 1).expect("surah in the catalog");
    // (surah, rung, days since the last review)
    for (s, level, ago) in [(114, 5, 3), (113, 5, 20), (112, 5, 40), (111, 4, 9), (110, 4, 2), (109, 3, 7), (108, 3, 1), (107, 2, 5), (106, 1, 1), (105, 0, 0)] {
        let p = part(s);
        h.listened(&p, &[], true, Some(today - ago - 1));
        let weak = if s == 107 { vec![WordRef { ayah: 3, word: 2 }, WordRef { ayah: 6, word: 1 }] } else { Vec::new() };
        h.listened(&p, &weak, false, None);
        for _ in 1..level {
            h.review(p.key(), Grade::Good, Some(today - ago));
        }
    }
    h.mark_ready(&part(104), Some(today - 1));
    h.set_lesson(cat, 103, 1, 2, Some(today - 2));
    h.lesson_learned(cat, Some(today - 2));
    h.set_lesson(cat, 103, 3, 3, Some(today));
    h.days = vec![today - 6, today - 5, today - 3, today - 1, today];
    h.rewards.push(Reward { at: 12, text: "Bike ride with Baba".into() });
    h.rewards.push(Reward { at: 20, text: "Trip to the lake".into() });
    // A near goal set five days ago: the next three surahs in two weeks.
    if let Some(s) = h.stretches(cat).get(2) {
        h.set_target(s, today - 5, 14);
    }
    h
}
