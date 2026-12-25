//! The HTTP API: routing, request checks and response formatting. Disk work
//! runs on Tokio's blocking pool through [`Storage`].

use std::convert::Infallible;
use std::fmt::{Display, Write as _};
use std::io::{self, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, FromRequestParts, Path, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufWriter};
use tokio_util::io::ReaderStream;
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::{info, warn, Level};

use crate::checkins::{Checkin, Checkins, JsonLog};
use crate::config::Config;
use crate::geo::Geo;
use crate::manifest::Manifest;
use crate::stats::{self, Report};
use crate::storage::{self, PublishError, Published, Storage, Stored};
use crate::{clock, flash, page};

/// Largest manifest accepted, in bytes.
/// The devices refuse a manifest over 4 KiB (`rahl_ota::MAX_LEN`); so
/// does the server, so nothing publishes that no device would accept.
const MAX_MANIFEST_SIZE: usize = 4 * 1024;
/// Check-ins shown on the status page.
const PAGE_CHECKINS: usize = 50;
/// Longest User-Agent kept in the check-in log, in characters.
const MAX_USER_AGENT: usize = 200;
/// Largest installer report accepted, in bytes.
const MAX_REPORT_SIZE: usize = 1024;
/// Longest installer error message kept, in characters.
const MAX_REPORT_ERROR: usize = 300;
/// Installer reports shown on the status page.
const PAGE_REPORTS: usize = 20;
/// The status page's usage figures cover this many days.
const STATS_DAYS: u64 = 30;

const TEXT: &str = "text/plain; charset=utf-8";
/// Release files never change once stored, so anything may cache them forever.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Everything the handlers share.
#[derive(Clone)]
pub struct AppState {
    config: Arc<Config>,
    storage: Arc<Storage>,
    checkins: Arc<Checkins>,
    installer: Arc<JsonLog<Report>>,
    geo: Arc<Geo>,
}

impl AppState {
    /// Opens the store under `config.data_dir`, creating it if needed.
    pub fn new(config: Config) -> io::Result<AppState> {
        let storage = Storage::open(&config.data_dir, config.keep_builds)?;
        let checkins = Checkins::open(config.data_dir.join("checkins.jsonl"))?;
        let installer = JsonLog::open(config.data_dir.join("installer.jsonl"))?;
        let geo = Geo::new(config.geoip_url.clone(), config.zoneinfo_dir.clone());
        Ok(AppState {
            config: Arc::new(config),
            storage: Arc::new(storage),
            checkins: Arc::new(checkins),
            installer: Arc::new(installer),
            geo: Arc::new(geo),
        })
    }
}

/// The whole API. GET routes answer HEAD too.
pub fn app(state: AppState) -> Router {
    let trace = TraceLayer::new_for_http()
        .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
        .on_response(DefaultOnResponse::new().level(Level::INFO));
    Router::new()
        .route("/", get(status_page))
        .route("/healthz", get(healthz))
        .route("/flash", get(flash::index))
        .route("/flash/picco", get(flash::picco))
        .route("/flash/{name}", get(flash::file))
        .route("/v1/time", get(time))
        .route("/v1/releases", get(releases))
        .route("/v1/installer", post(installer_report))
        .route(
            "/v1/manifest/{device}/{channel}",
            get(get_manifest).put(put_manifest),
        )
        .route(
            "/v1/files/{device}/{build}/{name}",
            get(get_file).put(put_file),
        )
        .fallback(|| async { AppError::new(StatusCode::NOT_FOUND, "not found") })
        .layer(trace)
        .with_state(state)
}

// ---- errors ----

/// An error answer: a status and a one-line plain-text explanation.
#[derive(Debug)]
pub struct AppError {
    status: StatusCode,
    message: String,
}

impl AppError {
    fn new(status: StatusCode, message: impl Into<String>) -> AppError {
        AppError {
            status,
            message: message.into(),
        }
    }

    fn bad_request(message: impl Into<String>) -> AppError {
        AppError::new(StatusCode::BAD_REQUEST, message)
    }

    fn not_found(message: impl Into<String>) -> AppError {
        AppError::new(StatusCode::NOT_FOUND, message)
    }

    fn conflict(message: impl Into<String>) -> AppError {
        AppError::new(StatusCode::CONFLICT, message)
    }

    fn too_large(max: u64) -> AppError {
        AppError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("the body is larger than {max} bytes"),
        )
    }

    /// Logs the details; the client learns only that something went wrong.
    fn internal(error: impl Display) -> AppError {
        tracing::error!(%error, "internal error");
        AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
    }
}

impl From<io::Error> for AppError {
    fn from(error: io::Error) -> AppError {
        AppError::internal(error)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            [(header::CONTENT_TYPE, TEXT)],
            format!("{}\n", self.message),
        )
            .into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

/// Runs blocking disk work off the async worker threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, AppError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(AppError::internal)
}

// ---- request helpers ----

/// The address of the device making the request: `X-Real-IP` (set by
/// Railway's edge proxy), else the first `X-Forwarded-For` entry, else the
/// TCP peer. `None` only when none of these is available.
pub struct ClientIp(pub Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        // Absent when the router runs without a socket (in tests, say).
        let peer = ConnectInfo::<SocketAddr>::from_request_parts(parts, state)
            .await
            .ok()
            .map(|ConnectInfo(addr)| addr.ip());
        Ok(ClientIp(client_ip(&parts.headers, peer)))
    }
}

pub fn client_ip(headers: &HeaderMap, peer: Option<IpAddr>) -> Option<IpAddr> {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let real_ip = header("x-real-ip").and_then(|value| value.trim().parse().ok());
    let forwarded = || {
        header("x-forwarded-for")
            .and_then(|value| value.split(',').next())
            .and_then(|first| first.trim().parse().ok())
    };
    // A dual-stack socket reports IPv4 peers as ::ffff:a.b.c.d.
    real_ip
        .or_else(forwarded)
        .or(peer)
        .map(|ip: IpAddr| ip.to_canonical())
}

/// The raw value of `key` in the query string. The parameters used here are
/// plain numbers, so no percent-decoding is needed.
fn query_param<'a>(uri: &'a Uri, key: &str) -> Option<&'a str> {
    uri.query()?.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        (name == key).then_some(value)
    })
}

fn check_name(what: &str, value: &str) -> Result<(), AppError> {
    if storage::is_valid_name(value) {
        Ok(())
    } else {
        Err(AppError::bad_request(format!(
            "invalid {what}: must match [a-z0-9-]{{1,32}}"
        )))
    }
}

/// Validates `/v1/files/{device}/{build}/{name}` and returns the build.
fn check_file_path(device: &str, build: &str, name: &str) -> Result<u32, AppError> {
    check_name("device", device)?;
    let build = storage::parse_u32(build).ok_or_else(|| {
        AppError::bad_request("invalid build: must be a decimal u32 without leading zeros")
    })?;
    if !storage::is_valid_file_name(name) {
        return Err(AppError::bad_request(
            "invalid file name: must match [A-Za-z0-9._-]{1,64} and not start with '.'",
        ));
    }
    Ok(build)
}

/// Upload endpoints need `Authorization: Bearer <RELEASE_TOKEN>`.
fn authorize(config: &Config, headers: &HeaderMap) -> Result<(), AppError> {
    let Some(expected) = config.release_token.as_deref() else {
        return Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "uploads are disabled: RELEASE_TOKEN is not set on the server",
        ));
    };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let (scheme, token) = value.split_once(' ')?;
            scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
        });
    // Comparing digests keeps the time taken independent of the input,
    // including its length.
    let matches = |token: &str| {
        bool::from(
            Sha256::digest(token)
                .as_slice()
                .ct_eq(Sha256::digest(expected).as_slice()),
        )
    };
    match given {
        Some(token) if matches(token) => Ok(()),
        _ => Err(AppError::new(
            StatusCode::UNAUTHORIZED,
            "missing or wrong bearer token",
        )),
    }
}

fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
}

/// Reads a small request body completely, refusing more than `max` bytes.
async fn read_body(mut body: Body, headers: &HeaderMap, max: usize) -> Result<Bytes, AppError> {
    if content_length(headers).is_some_and(|n| n > max as u64) {
        return Err(AppError::too_large(max as u64));
    }
    let mut buffer = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame =
            frame.map_err(|e| AppError::bad_request(format!("could not read the body: {e}")))?;
        if let Ok(data) = frame.into_data() {
            if buffer.len() + data.len() > max {
                return Err(AppError::too_large(max as u64));
            }
            buffer.extend_from_slice(&data);
        }
    }
    Ok(buffer.into())
}

/// The request's User-Agent, cut to `MAX_USER_AGENT` characters.
fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers.get(header::USER_AGENT).map(|ua| {
        String::from_utf8_lossy(ua.as_bytes())
            .chars()
            .take(MAX_USER_AGENT)
            .collect()
    })
}

// ---- handlers ----

async fn healthz() -> &'static str {
    "ok"
}

/// Server time for devices without a real-time clock, plus their time zone
/// when it can be worked out from their address.
async fn time(State(state): State<AppState>, ClientIp(ip): ClientIp) -> Response {
    let zone = match ip {
        Some(ip) => state.geo.zone_for(ip).await,
        None => None,
    };
    // Read the clock after the lookup, which can take up to two seconds.
    let now = clock::since_epoch();
    let mut body = format!("unix={}\nms={}\n", now.as_secs(), now.as_millis());
    if let Some(zone) = zone {
        let _ = writeln!(body, "tz={}", zone.tz);
        if let Some(posix) = zone.posix {
            let _ = writeln!(body, "posix={posix}");
        }
    }
    (
        [
            (header::CONTENT_TYPE, TEXT),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

/// The current manifest, exactly as uploaded. Each request is logged as a
/// check-in; devices pass their running build as `?build=N`.
async fn get_manifest(
    State(state): State<AppState>,
    Path((device, channel)): Path<(String, String)>,
    ClientIp(ip): ClientIp,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    check_name("device", &device)?;
    check_name("channel", &channel)?;

    let checkin = Checkin {
        t: clock::now_rfc3339(),
        device: device.clone(),
        channel: channel.clone(),
        build: query_param(&uri, "build").and_then(storage::parse_u32),
        ip: ip.map(|ip| ip.to_string()),
        ua: user_agent(&headers),
    };
    let (checkins, storage) = (state.checkins.clone(), state.storage.clone());
    let (d, c) = (device.clone(), channel.clone());
    let manifest = blocking(move || {
        if let Err(e) = checkins.record(checkin) {
            warn!(error = %e, "cannot write checkins.jsonl");
        }
        storage.read_manifest(&d, &c)
    })
    .await??;

    match manifest {
        Some(bytes) => Ok((
            [
                (header::CONTENT_TYPE, TEXT),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            bytes,
        )
            .into_response()),
        None => Err(AppError::not_found(format!(
            "no manifest published for {device}/{channel}"
        ))),
    }
}

/// Publishes a manifest (CI, with the bearer token).
async fn put_manifest(
    State(state): State<AppState>,
    Path((device, channel)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, AppError> {
    authorize(&state.config, &headers)?;
    check_name("device", &device)?;
    check_name("channel", &channel)?;
    let bytes = read_body(body, &headers, MAX_MANIFEST_SIZE).await?;

    // Refusals are logged with their reason, for whoever reads the server log.
    let refuse = |status: StatusCode, message: String| {
        warn!(%device, %channel, %message, "publish refused");
        AppError::new(status, message)
    };
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let manifest = Manifest::parse(&bytes)
        .map_err(|e| refuse(unprocessable, format!("invalid manifest: {e}")))?;
    if manifest.device != device || manifest.channel != channel {
        let message = format!(
            "the manifest is for {}/{}, not {device}/{channel}",
            manifest.device, manifest.channel
        );
        return Err(refuse(unprocessable, message));
    }
    if let Some(key) = &state.config.public_key {
        manifest
            .verify(&bytes, key)
            .map_err(|e| refuse(unprocessable, e.to_string()))?;
    }
    let force = matches!(query_param(&uri, "force"), Some("1" | "true"));

    let storage = state.storage.clone();
    let parsed = manifest.clone();
    let outcome = blocking(move || storage.publish(&parsed, &bytes, force)).await?;
    let build = manifest.build;
    match outcome {
        Ok(Published::Created { pruned }) => {
            info!(%device, %channel, build, version = %manifest.version, force, "published manifest");
            if !pruned.is_empty() {
                info!(%device, builds = ?pruned, "pruned old builds");
            }
            let message = format!(
                "published {device}/{channel} build {build} ({})\n",
                manifest.version
            );
            Ok((StatusCode::CREATED, [(header::CONTENT_TYPE, TEXT)], message).into_response())
        }
        Ok(Published::Unchanged) => {
            info!(%device, %channel, build, "manifest already published (identical)");
            let message = format!("{device}/{channel} build {build} is already published\n");
            Ok((StatusCode::OK, [(header::CONTENT_TYPE, TEXT)], message).into_response())
        }
        Err(PublishError::Invalid(message)) => Err(refuse(unprocessable, message)),
        Err(PublishError::Conflict(message)) => Err(refuse(StatusCode::CONFLICT, message)),
        Err(PublishError::Io(e)) => Err(e.into()),
    }
}

/// Stores a release file (CI, with the bearer token). Files are immutable:
/// the same content again is fine, different content is a conflict.
async fn put_file(
    State(state): State<AppState>,
    Path((device, build, name)): Path<(String, String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, AppError> {
    authorize(&state.config, &headers)?;
    let build = check_file_path(&device, &build, &name)?;
    let max = state.config.max_file_size;
    if content_length(&headers).is_some_and(|n| n > max) {
        return Err(AppError::too_large(max));
    }

    let storage = state.storage.clone();
    let (d, n) = (device.clone(), name.clone());
    let (upload, file) = blocking(move || storage.begin_upload(&d, build, &n)).await??;
    // On any error from here on, dropping `upload` deletes the partial file.
    let (sha256, size) = receive(body, tokio::fs::File::from_std(file), max).await?;

    let storage = state.storage.clone();
    let digest = sha256.clone();
    let stored = blocking(move || storage.finish_upload(upload, &digest)).await??;
    let reply = format!("sha256={sha256}\nsize={size}\n");
    match stored {
        Stored::Created => {
            info!(%device, build, %name, size, %sha256, "stored release file");
            Ok((StatusCode::CREATED, [(header::CONTENT_TYPE, TEXT)], reply).into_response())
        }
        Stored::Identical => {
            info!(%device, build, %name, "release file already stored (identical)");
            Ok((StatusCode::OK, [(header::CONTENT_TYPE, TEXT)], reply).into_response())
        }
        Stored::Conflict { existing_sha256 } => {
            warn!(%device, build, %name, %sha256, %existing_sha256, "upload refused: file exists with other content");
            Err(AppError::conflict(format!(
                "files/{device}/{build}/{name} already exists with different content (sha256={existing_sha256})"
            )))
        }
    }
}

/// Streams the body into `file`, hashing it on the way, and fsyncs the file.
/// Returns the SHA-256 (hex) and the size.
async fn receive(
    mut body: Body,
    file: tokio::fs::File,
    max: u64,
) -> Result<(String, u64), AppError> {
    let mut out = BufWriter::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    while let Some(frame) = body.frame().await {
        let frame =
            frame.map_err(|e| AppError::bad_request(format!("could not read the body: {e}")))?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        size += data.len() as u64;
        if size > max {
            return Err(AppError::too_large(max));
        }
        hasher.update(&data);
        out.write_all(&data).await?;
    }
    out.flush().await?;
    // The data must be on disk before the file is renamed into place.
    out.into_inner().sync_all().await?;
    Ok((hex::encode(hasher.finalize()), size))
}

/// A release file, with single-range support for resumable downloads.
async fn get_file(
    State(state): State<AppState>,
    Path((device, build, name)): Path<(String, String, String)>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let build = check_file_path(&device, &build, &name)?;
    let path = state.storage.file_path(&device, build, &name);
    let not_found = || AppError::not_found(format!("no file {device}/{build}/{name}"));
    let mut file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(not_found()),
        Err(e) => return Err(e.into()),
    };
    let metadata = file.metadata().await?;
    if !metadata.is_file() {
        return Err(not_found());
    }
    let size = metadata.len();
    let storage = state.storage.clone();
    let sha256 = blocking(move || storage.file_sha256(&path)).await??;
    let etag = format!("\"{sha256}\"");

    // If-Range: honour the range only if the client's partial copy is of
    // this exact file.
    let range = match headers.get(header::IF_RANGE) {
        Some(validator) if validator.as_bytes() != etag.as_bytes() => ByteRange::Full,
        _ => parse_range(headers.get(header::RANGE), size),
    };
    let response = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, &etag);
    let (response, start, len) = match range {
        ByteRange::Full => (response.status(StatusCode::OK), 0, size),
        ByteRange::Partial { start, end } => (
            response
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}")),
            start,
            end - start + 1,
        ),
        ByteRange::Unsatisfiable => {
            return response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .header(header::CONTENT_TYPE, TEXT)
                .body(Body::from("range not satisfiable\n"))
                .map_err(AppError::internal);
        }
    };
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        file.seek(SeekFrom::Start(start)).await?;
        Body::from_stream(ReaderStream::with_capacity(file.take(len), 64 * 1024))
    };
    response
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, len)
        .header(header::CACHE_CONTROL, IMMUTABLE)
        .body(body)
        .map_err(AppError::internal)
}

#[derive(Debug, PartialEq, Eq)]
enum ByteRange {
    Full,
    /// Inclusive byte positions.
    Partial {
        start: u64,
        end: u64,
    },
    Unsatisfiable,
}

/// Interprets a `Range` header for a file of `size` bytes. Single ranges
/// only: `bytes=START-`, `bytes=START-END` and `bytes=-SUFFIX`. Anything
/// else (several ranges, other units, bad syntax) is ignored and the whole
/// file is sent, as RFC 9110 allows.
fn parse_range(header: Option<&HeaderValue>, size: u64) -> ByteRange {
    let Some(value) = header.and_then(|v| v.to_str().ok()) else {
        return ByteRange::Full;
    };
    let Some((unit, spec)) = value.split_once('=') else {
        return ByteRange::Full;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") || spec.contains(',') {
        return ByteRange::Full;
    }
    let Some((first, last)) = spec.split_once('-') else {
        return ByteRange::Full;
    };
    let (first, last) = (first.trim(), last.trim());
    // Positions too big for a u64 are certainly past the end of the file.
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().unwrap_or(u64::MAX))
    };
    match (number(first), number(last)) {
        (None, Some(suffix)) if first.is_empty() => {
            if suffix == 0 || size == 0 {
                ByteRange::Unsatisfiable
            } else {
                ByteRange::Partial {
                    start: size - suffix.min(size),
                    end: size - 1,
                }
            }
        }
        (Some(start), None) if last.is_empty() => {
            if start < size {
                ByteRange::Partial {
                    start,
                    end: size - 1,
                }
            } else {
                ByteRange::Unsatisfiable
            }
        }
        (Some(start), Some(end)) => {
            if start <= end && start < size {
                ByteRange::Partial {
                    start,
                    end: end.min(size - 1),
                }
            } else {
                ByteRange::Unsatisfiable
            }
        }
        _ => ByteRange::Full,
    }
}

/// One current release, as listed by `/v1/releases`.
#[derive(Serialize)]
struct Release<'a> {
    device: &'a str,
    channel: &'a str,
    build: u32,
    version: &'a str,
    date: Option<&'a str>,
    commit: Option<&'a str>,
    size: u64,
    notes: Option<&'a str>,
}

async fn releases(State(state): State<AppState>) -> Result<Response, AppError> {
    let storage = state.storage.clone();
    let manifests = blocking(move || storage.current_manifests()).await??;
    let list: Vec<Release> = manifests
        .iter()
        .map(|m| Release {
            device: &m.device,
            channel: &m.channel,
            build: m.build,
            version: &m.version,
            date: m.date.as_deref(),
            commit: m.commit.as_deref(),
            size: m.size,
            notes: m.notes.as_deref(),
        })
        .collect();
    let json = serde_json::to_vec(&list).map_err(AppError::internal)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        json,
    )
        .into_response())
}

/// What the web installer sends after each step.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportBody {
    step: String,
    ok: bool,
    device: Option<String>,
    build: Option<u32>,
    error: Option<String>,
}

/// `POST /v1/installer`: the web installer reports a step it finished or
/// that failed. Anyone may post; it only feeds the status page's figures.
async fn installer_report(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, AppError> {
    let bytes = read_body(body, &headers, MAX_REPORT_SIZE).await?;
    let body: ReportBody = serde_json::from_slice(&bytes)
        .map_err(|e| AppError::bad_request(format!("invalid report: {e}")))?;
    if !stats::STEPS.contains(&body.step.as_str()) {
        return Err(AppError::bad_request(format!(
            "unknown step {:?}",
            body.step
        )));
    }
    if let Some(device) = &body.device {
        check_name("device", device)?;
    }
    let report = Report {
        t: clock::now_rfc3339(),
        step: body.step,
        ok: body.ok,
        device: body.device,
        build: body.build,
        // The page already strips MACs; a hand-made post might not.
        error: body.error.map(|e| {
            stats::redact_macs(&e)
                .chars()
                .take(MAX_REPORT_ERROR)
                .collect()
        }),
        ip: ip.map(|ip| ip.to_string()),
        ua: user_agent(&headers),
    };
    let installer = state.installer.clone();
    blocking(move || installer.record(report)).await??;
    Ok(StatusCode::NO_CONTENT)
}

async fn status_page(State(state): State<AppState>) -> Result<Response, AppError> {
    let (storage, checkins, installer) = (
        state.storage.clone(),
        state.checkins.clone(),
        state.installer.clone(),
    );
    let since = clock::rfc3339(
        clock::since_epoch()
            .as_secs()
            .saturating_sub(STATS_DAYS * 86_400),
    );
    let (manifests, usage) = blocking(move || -> io::Result<_> {
        let usage = page::Usage {
            days: STATS_DAYS,
            devices: stats::devices(&checkins.all()?, &since),
            installer: stats::installer(&installer.all()?, &since),
            reports: installer.recent(PAGE_REPORTS),
        };
        Ok((storage.current_manifests()?, usage))
    })
    .await??;
    let checkins = state.checkins.recent(PAGE_CHECKINS);
    let html = page::render(&manifests, &usage, &checkins, &clock::now_rfc3339());
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            // Defence in depth: the page needs nothing but its inline styles.
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'",
            ),
        ],
        html,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        let range =
            |value: &str, size| parse_range(Some(&HeaderValue::from_str(value).unwrap()), size);
        use ByteRange::*;
        assert_eq!(parse_range(None, 100), Full);
        assert_eq!(range("bytes=0-", 100), Partial { start: 0, end: 99 });
        assert_eq!(range("bytes=10-19", 100), Partial { start: 10, end: 19 });
        assert_eq!(range("bytes=90-500", 100), Partial { start: 90, end: 99 });
        assert_eq!(range("bytes=99-99", 100), Partial { start: 99, end: 99 });
        assert_eq!(range("bytes=-10", 100), Partial { start: 90, end: 99 });
        assert_eq!(range("bytes=-500", 100), Partial { start: 0, end: 99 });
        assert_eq!(range("Bytes = 5 - 6", 100), Partial { start: 5, end: 6 });
        assert_eq!(range("bytes=100-", 100), Unsatisfiable);
        assert_eq!(range("bytes=99999999999999999999999-", 100), Unsatisfiable);
        assert_eq!(range("bytes=20-10", 100), Unsatisfiable);
        assert_eq!(range("bytes=-0", 100), Unsatisfiable);
        assert_eq!(range("bytes=0-", 0), Unsatisfiable);
        assert_eq!(range("bytes=0-1,5-6", 100), Full);
        assert_eq!(range("items=0-5", 100), Full);
        assert_eq!(range("bytes=abc-", 100), Full);
        assert_eq!(range("bytes=-", 100), Full);
        assert_eq!(range("bytes=+1-2", 100), Full);
        assert_eq!(range("bytes", 100), Full);
    }

    #[test]
    fn client_address() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut map = HeaderMap::new();
            for &(name, value) in pairs {
                map.insert(name, value.parse().unwrap());
            }
            map
        };
        let peer: Option<IpAddr> = Some("::ffff:198.51.100.9".parse().unwrap());
        let ip = |s: &str| Some(s.parse::<IpAddr>().unwrap());
        assert_eq!(client_ip(&headers(&[]), peer), ip("198.51.100.9"));
        assert_eq!(client_ip(&headers(&[]), None), None);
        assert_eq!(
            client_ip(
                &headers(&[("x-forwarded-for", "203.0.113.1, 10.0.0.1")]),
                peer
            ),
            ip("203.0.113.1")
        );
        assert_eq!(
            client_ip(
                &headers(&[
                    ("x-real-ip", "2001:db8::7"),
                    ("x-forwarded-for", "203.0.113.1")
                ]),
                peer
            ),
            ip("2001:db8::7")
        );
        // An unusable header falls through to the next source.
        assert_eq!(
            client_ip(&headers(&[("x-real-ip", "unknown")]), peer),
            ip("198.51.100.9")
        );
    }

    #[test]
    fn query_params() {
        let uri: Uri = "/v1/manifest/x4pro/stable?a=1&build=42&force"
            .parse()
            .unwrap();
        assert_eq!(query_param(&uri, "build"), Some("42"));
        assert_eq!(query_param(&uri, "force"), Some(""));
        assert_eq!(query_param(&uri, "missing"), None);
        assert_eq!(query_param(&"/v1/time".parse().unwrap(), "build"), None);
    }
}
