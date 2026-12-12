//! Host implementations of the `x4_*` platform calls, so the library's
//! tests exercise the real pack. `/quran/...` maps to `out/pack/...` and
//! `/rahl/...` to `target/rahl_host/...` under the repository root.

use std::ffi::{c_char, CStr};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

static BASE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The tests and `examples/mem_budget.rs` point it at the repository root.
#[allow(dead_code)]
pub fn set_base(repo_root: &Path) {
    *BASE.lock().unwrap() = Some(repo_root.to_path_buf());
}

fn map(path: *const c_char) -> Option<PathBuf> {
    let p = unsafe { CStr::from_ptr(path) }.to_str().ok()?;
    let root = BASE.lock().unwrap().clone().unwrap_or_else(|| PathBuf::from("."));
    if let Some(rest) = p.strip_prefix("/quran/") {
        // RAHL_PACK picks another pack (e.g. out/pack_all, all 604 pages).
        let pack = std::env::var("RAHL_PACK").unwrap_or_else(|_| "out/pack".into());
        Some(root.join(pack).join(rest))
    } else if let Some(rest) = p.strip_prefix("/rahl/") {
        // RAHL_HOST_DIR keeps a tool's state and config apart from the tests'.
        let dir = root.join(std::env::var("RAHL_HOST_DIR").unwrap_or_else(|_| "target/rahl_host".into()));
        let _ = fs::create_dir_all(&dir);
        Some(dir.join(rest))
    } else {
        None
    }
}

#[no_mangle]
pub extern "C" fn x4_alloc(size: usize, align: usize) -> *mut u8 {
    let layout = std::alloc::Layout::from_size_align(size.max(1), align).unwrap();
    unsafe { std::alloc::alloc(layout) }
}

#[no_mangle]
pub extern "C" fn x4_free(_ptr: *mut u8) {
    // Only the device build routes the global allocator through x4_alloc.
}

#[no_mangle]
pub extern "C" fn x4_file_size(path: *const c_char) -> i64 {
    let Some(p) = map(path) else { return -1 };
    match fs::metadata(p) {
        Ok(m) => m.len() as i64,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => -1,
        Err(_) => -2,
    }
}

/// Card reads so far (`examples/mem_budget.rs` reports them a screen).
pub static READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[no_mangle]
pub extern "C" fn x4_file_read(path: *const c_char, offset: u32, buf: *mut u8, len: u32) -> i32 {
    READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let Some(p) = map(path) else { return -1 };
    let Ok(mut f) = fs::File::open(p) else { return -1 };
    if f.seek(SeekFrom::Start(offset as u64)).is_err() {
        return -1;
    }
    let out = unsafe { std::slice::from_raw_parts_mut(buf, len as usize) };
    f.read(out).map(|n| n as i32).unwrap_or(-1)
}

#[no_mangle]
pub extern "C" fn x4_file_write(path: *const c_char, buf: *const u8, len: u32) -> i32 {
    let Some(p) = map(path) else { return -1 };
    let data = unsafe { std::slice::from_raw_parts(buf, len as usize) };
    fs::write(p, data).map(|_| 0).unwrap_or(-1)
}

#[no_mangle]
pub extern "C" fn x4_log(msg: *const u8, len: usize) {
    let s = unsafe { std::slice::from_raw_parts(msg, len) };
    eprintln!("[rahl] {}", String::from_utf8_lossy(s));
}

#[no_mangle]
pub extern "C" fn x4_millis() -> u32 {
    static START: Mutex<Option<Instant>> = Mutex::new(None);
    let mut s = START.lock().unwrap();
    let start = *s.get_or_insert_with(Instant::now);
    start.elapsed().as_millis() as u32
}

#[no_mangle]
pub extern "C" fn x4_panic(msg: *const u8, len: usize) -> ! {
    let s = unsafe { std::slice::from_raw_parts(msg, len) };
    panic!("{}", String::from_utf8_lossy(s));
}
