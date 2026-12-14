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
        if !p.is_null() {
            let now = NOW.fetch_add(l.size(), Relaxed) + l.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l);
        NOW.fetch_sub(l.size(), Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = System.realloc(p, l, new);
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
    let panel = 3 * n;
    let start = NOW.load(Relaxed);
    PEAK.store(start, Relaxed);
    let held = || NOW.load(Relaxed) - start;
    let peak = || PEAK.load(Relaxed) - start;

    // The original X4 has gray (SDK: SSD1677, 4 levels) but no touch or light.
    let r = rahl_open(CAP_GRAY);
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
    unsafe {
        assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
    }
    let after_first = (held(), peak());
    settle(r);
    let after_prefetch = (held(), peak());
    for _ in 0..pages {
        let before = PEAK.swap(NOW.load(Relaxed), Relaxed);
        unsafe {
            rahl_event(r, EV_NEXT, 0, 0);
            assert!(rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) >= 0);
        }
        settle(r);
        worst_turn = worst_turn.max(peak());
        PEAK.fetch_max(before, Relaxed);
    }
    let last_page = unsafe { rahl_page(r) };
    let report = unsafe { rahl_mem_report(r) };

    println!("pack {pack}, {pages} turns (to page {last_page}), cache_kib {}", cache_kib.as_deref().unwrap_or("3072 (default)"));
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
    println!();
    println!(
        "Rust peak + panel buffers: {} of the original X4's ~400 KiB (less Wi-Fi, stacks and the SDK)",
        kib(PEAK.load(Relaxed) - start + panel).trim()
    );
    unsafe { rahl_close(r) };
}
