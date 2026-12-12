//! A hash of every page's panel planes, as the X4 reader renders them: run it
//! before and after a change to the rendering path to show the pages did not
//! move by a pixel.
//!
//! ```text
//! cargo run -p quran-x4 --example render_hashes --release -- [--pack out/pack_all] > before.txt
//! ```

use std::path::PathBuf;

use quran_x4::*;

fn fnv(h: &mut u64, data: &[u8]) {
    for &b in data {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100_0000_01b3);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pack = args.iter().position(|a| a == "--pack").and_then(|i| args.get(i + 1).cloned()).unwrap_or_else(|| "out/pack_all".into());
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let host_dir = "target/rahl_render_hashes";
    let _ = std::fs::remove_dir_all(root.join(host_dir));
    std::env::set_var("RAHL_PACK", &pack);
    std::env::set_var("RAHL_HOST_DIR", host_dir);
    host::set_base(&root);

    let r = rahl_open(CAP_GRAY);
    assert!(!r.is_null(), "{}", unsafe { std::ffi::CStr::from_ptr(rahl_error()).to_string_lossy() });
    let n = 100 * 480;
    let (mut base, mut lsb, mut msb) = (vec![0u8; n], vec![0u8; n], vec![0u8; n]);
    let mut all = 0xcbf2_9ce4_8422_2325u64;
    let mut last = 0;
    loop {
        let page = unsafe { rahl_page(r) };
        if page == last {
            break;
        }
        last = page;
        let kind = unsafe { rahl_render(r, base.as_mut_ptr(), lsb.as_mut_ptr(), msb.as_mut_ptr(), 1) };
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for p in [&base, &lsb, &msb] {
            fnv(&mut h, p);
        }
        fnv(&mut all, &h.to_le_bytes());
        println!("{page:>3} {kind} {h:016x}");
        unsafe { rahl_event(r, EV_NEXT, 0, 0) };
    }
    println!("all {all:016x}");
    unsafe { rahl_close(r) };
}
