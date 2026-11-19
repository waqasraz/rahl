//! `cargo run -p rahl-net --example fetch_release -- DEVICE CHANNEL [SERVER]`:
//! what a device does for an update check and download, against a server:
//! fetch the manifest, verify it with the release key, download the file
//! and check its size and SHA-256.
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let device = args.next().unwrap_or_else(|| "kobo".into());
    let channel = args.next().unwrap_or_else(|| "stable".into());
    let server = args.next().unwrap_or_else(|| rahl_net::DEFAULT_SERVER.into());
    let c = rahl_net::Client::new(&server, "rahl-fetch-release").expect("server URL");
    let t = Instant::now();
    let m = match rahl_net::latest(&c, &device, &channel, 0, &[]) {
        Ok(m) => m,
        Err(e) => {
            println!("manifest: {e}");
            std::process::exit(1);
        }
    };
    println!("manifest ok in {} ms: {} {} build {} ({}), {} bytes", t.elapsed().as_millis(), m.device, m.channel, m.build, m.version, m.size);
    let t = Instant::now();
    let mut n = 0u64;
    match rahl_net::download(&c, &m, |chunk| {
        n += chunk.len() as u64;
        Ok(())
    }, |_, _| true) {
        Ok(()) => println!("download ok: {n} bytes in {} ms, size and sha256 match", t.elapsed().as_millis()),
        Err(e) => println!("download: {e}"),
    }
}
