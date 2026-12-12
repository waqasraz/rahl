//! How much RAM the X4 reader needs: the question for the original Xteink X4
//! (ESP32-C3, 400 KB of RAM, no PSRAM; see docs/x4.md).
//!
//! Opens the reader on a pack, renders page 1, lets the prefetch settle, then
//! turns pages, counting every heap byte the Rust side holds. It prints the
//! peak and what the reader keeps between turns, by part.
//!
//! ```text
//! cargo run -p quran-x4 --example mem_budget --release -- [--pack out/pack_all] [--pages 20] [--cache-kib 3072]
//! ```
//!
//! The panel buffers the firmware passes in (three 48 KB planes on the X4)
//! are allocated before counting starts and listed apart: on the device they
//! belong to the C++ side, but they come out of the same RAM.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use quran_x4::*;

struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = System.alloc(l);
        track(p, l.size(), true);
        if !p.is_null() {
            let now = NOW.fetch_add(l.size(), Relaxed) + l.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        track(p, l.size(), false);
        System.dealloc(p, l);
        NOW.fetch_sub(l.size(), Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        track(p, l.size(), false);
        let q = System.realloc(p, l, new);
        track(q, new, true);
        if !q.is_null() {
            if new >= l.size() {
                let now = NOW.fetch_add(new - l.size(), Relaxed) + new - l.size();
                PEAK.fetch_max(now, Relaxed);
            } else {
                NOW.fetch_sub(l.size() - new, Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

/// Live allocations of at least `BIG` bytes (pointer, size), to name what
/// "other" is made of.
const BIG: usize = 2048;
static LIVE: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());
static TRACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// With MEM_BUDGET_BY_CALLER set: every live block of the reader's open,
/// by the function that asked for it (pointer, size, caller).
static BY_CALLER: std::sync::Mutex<Vec<(usize, usize, String)>> = std::sync::Mutex::new(Vec::new());
static CALLERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn by_caller(p: *mut u8, size: usize, add: bool) {
    if !CALLERS.load(Relaxed) {
        return;
    }
    CALLERS.store(false, Relaxed);
    if let Ok(mut l) = BY_CALLER.lock() {
        if add {
            let bt = std::backtrace::Backtrace::force_capture().to_string();
            let who = bt
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.starts_with("at ") && (l.contains("quran") || l.contains("rahl_ota")) && !l.contains("mem_budget"))
                .map(|l| l.split_once(": ").map_or(l, |(_, f)| f).chars().take(90).collect::<String>())
                .next()
                .unwrap_or_default();
            l.push((p as usize, size, who));
        } else if let Some(i) = l.iter().position(|&(q, _, _)| q == p as usize) {
            l.swap_remove(i);
        }
    }
    CALLERS.store(true, Relaxed);
}

fn track(p: *mut u8, size: usize, add: bool) {
    by_caller(p, size, add);
    if size < BIG || !TRACK.load(Relaxed) {
        return;
    }
    // Not while the list itself grows (it allocates through us).
    TRACK.store(false, Relaxed);
    if let Ok(mut l) = LIVE.lock() {
        // A full list stops listing (it never grows while counting).
        if add && l.len() < l.capacity() {
            l.push((p as usize, size));
            if size >= std::env::var("MEM_BUDGET_TRACE").ok().and_then(|v| v.parse().ok()).unwrap_or(usize::MAX) {
                let bt = std::backtrace::Backtrace::force_capture().to_string();
                let ours: Vec<&str> = bt.lines().filter(|l| l.contains("quran") && !l.contains(" at ") && !l.contains("mem_budget")).take(3).collect();
                eprintln!("alloc {} KiB:\n{}", size / 1024, ours.join("\n"));
            }
        } else if let Some(i) = l.iter().position(|&(q, _)| q == p as usize) {
            l.swap_remove(i);
        }
    }
    TRACK.store(true, Relaxed);
}

fn kib(n: usize) -> String {
    format!("{:>6} KiB", n.div_ceil(1024))
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pack = arg(&args, "--pack").unwrap_or_else(|| "out/pack_all".into());
    let pages: usize = arg(&args, "--pages").and_then(|s| s.parse().ok()).unwrap_or(20);
    let cache_kib = arg(&args, "--cache-kib");

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if !root.join(&pack).join("pack.idx").exists() {
        eprintln!("no pack at {pack}: build one (docs/flashing.md) or pass --pack");
        std::process::exit(2);
    }
    // Its own state and config, so the tests' are left alone; page 1 each run.
    let host_dir = "target/rahl_mem_budget";
    let dir = root.join(host_dir);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(k) = &cache_kib {
        std::fs::write(dir.join("rahl.cfg"), format!("cache_kib={k}\n")).unwrap();
    }
    std::env::set_var("RAHL_PACK", &pack);
    std::env::set_var("RAHL_HOST_DIR", host_dir);
    host::set_base(&root);

    // Rotation 1 (portrait on the X4): 480 rows of 100 bytes per plane.
    let n = 100 * 480;
    let (mut base, mut lsb, mut msb) = (vec![0u8; n], vec![0u8; n], vec![0u8; n]);
    // The C3 has the SDK's frame buffer and two gray strips; the others
    // three whole planes.
    // The tool's own lists, before counting starts.
    LIVE.lock().unwrap().reserve(4096);
    if std::env::var_os("MEM_BUDGET_BY_CALLER").is_some() {
        BY_CALLER.lock().unwrap().reserve(1 << 16);
    }
    let panel = if cfg!(feature = "lowmem") { n + 2 * 40 * 100 } else { 3 * n };
    let start = NOW.load(Relaxed);
    PEAK.store(start, Relaxed);
    let held = || NOW.load(Relaxed) - start;
    let peak = || PEAK.load(Relaxed) - start;

    // The original X4 has gray (SDK: SSD1677, 4 levels) but no touch or light.
    TRACK.store(true, Relaxed);
    let callers = std::env::var_os("MEM_BUDGET_BY_CALLER").is_some();
    if callers {
        CALLERS.store(true, Relaxed);
    }
    let r = rahl_open(CAP_GRAY);
    if callers {
        CALLERS.store(false, Relaxed);
        let mut sums: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
        for (_, n, who) in BY_CALLER.lock().unwrap().iter() {
            let e = sums.entry(who.clone()).or_default();
            e.0 += n;
            e.1 += 1;
        }
        let mut v: Vec<_> = sums.into_iter().collect();
        v.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
        eprintln!("held after open, by caller:");
        for (who, (n, count)) in v.iter().take(15) {
            eprintln!("{:>7} B in {count:>5} blocks  {who}", n);
        }
    }
    if r.is_null() {
        eprintln!("open failed: {}", unsafe { std::ffi::CStr::from_ptr(rahl_error()).to_string_lossy() });
        std::process::exit(1);
    }
    let after_open = (held(), peak());

    let mut worst_turn = 0usize;
    let settle = |r| unsafe {
        let mut n = 0;
        while rahl_prefetch(r) == 1 && n < 64 {
            n += 1;
        }
    };
    // A screen as the firmware shows it: the original X4 (`--features
    // lowmem`) then draws the gray masks a panel strip at a time.
    let strip = vec![0u8; 2 * 40 * 100];
    let show = |r: *mut Reader, base: &mut [u8], lsb: &mut [u8], msb: &mut [u8], strip: &mut Vec<u8>| unsafe {
        let kind = rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1);
        assert!(kind >= 0, "{}", std::ffi::CStr::from_ptr(rahl_error()).to_string_lossy());
        if cfg!(feature = "lowmem") && kind == 0 {
            let (l, m) = strip.split_at_mut(40 * 100);
            for y0 in (0..480).step_by(40) {
                assert_eq!(rahl_gray_strip(r, l.as_mut_ptr(), m.as_mut_ptr(), y0, 40, 1), 0);
            }
        }
    };
    let mut strip = strip;
    show(r, &mut base, &mut lsb, &mut msb, &mut strip);
    let after_first = (held(), peak());
    settle(r);
    let after_prefetch = (held(), peak());
    for _ in 0..pages {
        let before = PEAK.swap(NOW.load(Relaxed), Relaxed);
        unsafe {
            rahl_event(r, EV_NEXT, 0, 0);
        }
        show(r, &mut base, &mut lsb, &mut msb, &mut strip);
        settle(r);
        worst_turn = worst_turn.max(peak());
        PEAK.fetch_max(before, Relaxed);
    }
    let last_page = unsafe { rahl_page(r) };
    let reads = host::READS.load(Relaxed);
    let (hits, misses) = unsafe { rahl_cache_stats(r) };
    let screens = pages as u64 + 1;
    let report = unsafe { rahl_mem_report(r) };

    println!("pack {pack}, {pages} turns (to page {last_page}), cache_kib {}", cache_kib.as_deref().unwrap_or("3072 (default)"));
    println!("a screen: {} card reads, {} glyphs rasterized, {} drawn from the cache", reads / screens, misses / screens, hits / screens);
    println!();
    println!("                         held       peak");
    println!("after open           {}  {}", kib(after_open.0), kib(after_open.1));
    println!("first page drawn     {}  {}", kib(after_first.0), kib(after_first.1));
    println!("neighbours prefetched{}  {}", kib(after_prefetch.0), kib(after_prefetch.1));
    println!("after the turns      {}  {}  (worst turn)", kib(held()), kib(worst_turn));
    println!();
    println!("held now, by part:");
    let mut parts = 0;
    for (name, bytes) in &report {
        parts += bytes;
        println!("  {name:<22}{}", kib(*bytes));
    }
    println!("  {:<22}{}", "other", kib(held().saturating_sub(parts)));
    println!("  {:<22}{}  (C++ side, not counted above)", "panel buffers", kib(panel));
    // Done counting: the list is read without tracking its own copy.
    TRACK.store(false, Relaxed);
    let mut big: Vec<usize> = LIVE.lock().unwrap().iter().map(|&(_, n)| n).collect();
    big.sort_unstable_by(|a, b| b.cmp(a));
    println!("  live blocks of {} KiB or more: {}", BIG / 1024, big.iter().map(|n| n.div_ceil(1024).to_string()).collect::<Vec<_>>().join(" "));
    println!();
    println!(
        "Rust peak + panel buffers: {} of the original X4's ~400 KiB (less Wi-Fi, stacks and the SDK)",
        kib(PEAK.load(Relaxed) - start + panel).trim()
    );
    unsafe { rahl_close(r) };
}
