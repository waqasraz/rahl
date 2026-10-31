//! `cargo run -p midad-net --example probe [https://server]`: SNTP, then a
//! GET of the server's /v1/time (or any HTTPS URL's root), printing timings.
use std::time::{Duration, Instant};

fn main() {
    let t = Instant::now();
    match midad_net::sntp::now_ms(Duration::from_secs(3)) {
        Ok((ms, server)) => println!("ntp {server}: {ms} ({} ms)", t.elapsed().as_millis()),
        Err(e) => println!("ntp failed: {e}"),
    }
    let base = std::env::args().nth(1).unwrap_or_else(|| midad_net::DEFAULT_SERVER.to_string());
    let c = midad_net::Client::new(&base, "midad-probe").expect("url");
    let t = Instant::now();
    match midad_net::server_time(&c) {
        Ok(st) => println!("server time {st:?} ({} ms)", t.elapsed().as_millis()),
        Err(e) => {
            println!("server time failed: {e}");
            match c.get("/", 1 << 20) {
                Ok((head, body)) => println!("GET / -> {} ({} bytes, {} ms)", head.status, body.len(), t.elapsed().as_millis()),
                Err(e) => println!("GET / failed: {e}"),
            }
        }
    }
}
