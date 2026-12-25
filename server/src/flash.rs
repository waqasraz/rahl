//! The web installer: a page per reader (`/flash` for the Xteink X4,
//! `/flash/picco` for the BOOX Picco) and the scripts they share, compiled
//! into the binary. The page talks to the reader over Web Serial (Chrome,
//! Edge), backs up its flash, installs the newest stable build into the free
//! app slot, and copies the Quran pack to the card. Firmware and pack come
//! from this server's own `/v1/manifest` and `/v1/files`, so the page needs
//! no other origin. Third-party scripts are vendored; see `flash/NOTICE`.

use axum::extract::Path;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

/// Everything the page may load: itself, its own scripts, and this server's
/// API. `wasm-unsafe-eval` is not needed; esptool-js inflates with pako in JS.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                   img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// (name, content type, bytes) of every file under `/flash/`.
const FILES: &[(&str, &str, &[u8])] = &[
    ("app.js", "text/javascript; charset=utf-8", include_bytes!("flash/app.js")),
    ("core.js", "text/javascript; charset=utf-8", include_bytes!("flash/core.js")),
    ("style.css", "text/css; charset=utf-8", include_bytes!("flash/style.css")),
    ("esptool.js", "text/javascript; charset=utf-8", include_bytes!("flash/esptool.js")),
    ("spark-md5.js", "text/javascript; charset=utf-8", include_bytes!("flash/spark-md5.js")),
    ("fflate.js", "text/javascript; charset=utf-8", include_bytes!("flash/fflate.js")),
    ("NOTICE", "text/plain; charset=utf-8", include_bytes!("flash/NOTICE")),
    ("LICENSE.esptool-js", "text/plain; charset=utf-8", include_bytes!("flash/LICENSE.esptool-js")),
    ("LICENSE.fflate", "text/plain; charset=utf-8", include_bytes!("flash/LICENSE.fflate")),
    ("LICENSE.spark-md5", "text/plain; charset=utf-8", include_bytes!("flash/LICENSE.spark-md5")),
];

const INDEX: &str = include_str!("flash/index.html");
const PICCO: &str = include_str!("flash/picco.html");

/// `GET /flash`: the installer page for the Xteink X4.
pub async fn index() -> Response {
    page(INDEX)
}

/// `GET /flash/picco`: the installer page for the BOOX Picco.
pub async fn picco() -> Response {
    page(PICCO)
}

fn page(html: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_SECURITY_POLICY, CSP),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        html,
    )
        .into_response()
}

/// `GET /flash/{name}`: one of the page's files.
pub async fn file(Path(name): Path<String>) -> Response {
    match FILES.iter().find(|(n, _, _)| *n == name) {
        Some((_, kind, bytes)) => (
            [
                (header::CONTENT_TYPE, *kind),
                // Revalidated each load: a server deploy changes them.
                (header::CACHE_CONTROL, "no-cache"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            *bytes,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}
