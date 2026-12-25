//! End-to-end tests: the whole router, in-process, against a temporary
//! DATA_DIR. Manifests are signed exactly as CI must sign them.

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::extract::Path;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::routing::get;
use axum::Router;
use ed25519_dalek::{Signer, SigningKey};
use http_body_util::BodyExt;
use rahl_ota_server::{app, AppState, Config};
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio_util::io::ReaderStream;
use tower::ServiceExt;

const TOKEN: &str = "test-release-token-0123456789";

/// A server on a fresh temporary DATA_DIR.
struct Server {
    dir: TempDir,
    router: Router,
    key: SigningKey,
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Reply {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).expect("a UTF-8 body")
    }

    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .unwrap_or_else(|| panic!("no {name} header"))
            .to_str()
            .unwrap()
    }
}

impl Server {
    /// Uploads enabled, signatures checked, three builds kept, no geo lookup.
    fn new() -> Server {
        Server::with(|_| {})
    }

    fn with(adjust: impl FnOnce(&mut Config)) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let key = SigningKey::from_bytes(&[42; 32]);
        let mut config = Config::new(dir.path());
        config.release_token = Some(TOKEN.to_owned());
        config.public_key = Some(key.verifying_key());
        config.keep_builds = 3;
        adjust(&mut config);
        let router = app(AppState::new(config).unwrap());
        Server { dir, router, key }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    async fn send(&self, request: Request<Body>) -> Reply {
        send(&self.router, request).await
    }

    async fn get(&self, uri: &str) -> Reply {
        self.get_with(uri, &[]).await
    }

    async fn get_with(&self, uri: &str, headers: &[(&str, &str)]) -> Reply {
        let mut request = Request::get(uri);
        for &(name, value) in headers {
            request = request.header(name, value);
        }
        self.send(request.body(Body::empty()).unwrap()).await
    }

    /// A PUT with the release token.
    async fn put(&self, uri: &str, body: impl Into<Body>) -> Reply {
        let request = Request::put(uri)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(body.into())
            .unwrap();
        self.send(request).await
    }

    async fn upload(&self, device: &str, build: u32, data: &[u8]) -> Reply {
        self.put(
            &format!("/v1/files/{device}/{build}/firmware.bin"),
            data.to_vec(),
        )
        .await
    }

    async fn publish(&self, device: &str, channel: &str, manifest: &str) -> Reply {
        self.put(
            &format!("/v1/manifest/{device}/{channel}"),
            manifest.to_owned(),
        )
        .await
    }

    /// A manifest for `data` as `firmware.bin` of `build`, signed with the
    /// server's key; `extra` lines go just before `sig=`.
    fn manifest(
        &self,
        device: &str,
        channel: &str,
        build: u32,
        data: &[u8],
        extra: &str,
    ) -> String {
        sign(&self.key, &unsigned(device, channel, build, data, extra))
    }

    /// Uploads and publishes `firmware(build)`; returns the manifest.
    async fn release(&self, device: &str, channel: &str, build: u32) -> String {
        let data = firmware(build);
        let reply = self.upload(device, build, &data).await;
        assert!(
            reply.status.is_success(),
            "upload: {} {}",
            reply.status,
            reply.text()
        );
        let manifest = self.manifest(device, channel, build, &data, "");
        let reply = self.publish(device, channel, &manifest).await;
        assert_eq!(
            reply.status,
            StatusCode::CREATED,
            "publish: {}",
            reply.text()
        );
        manifest
    }

    fn builds_on_disk(&self, device: &str) -> Vec<u32> {
        let mut builds: Vec<u32> = fs::read_dir(self.path(&format!("files/{device}")))
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .into_string()
                    .unwrap()
                    .parse()
                    .unwrap()
            })
            .collect();
        builds.sort_unstable();
        builds
    }

    fn checkins(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.path("checkins.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

async fn send(router: &Router, request: Request<Body>) -> Reply {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        headers,
        body,
    }
}

/// 1000 bytes, different for each build.
fn firmware(build: u32) -> Vec<u8> {
    (0..1000u32).map(|i| (i * 31 + build) as u8).collect()
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn unsigned(device: &str, channel: &str, build: u32, data: &[u8], extra: &str) -> String {
    format!(
        "rahl-ota 1\ndevice={device}\nchannel={channel}\nbuild={build}\nversion=0.2.{build}\n\
         commit=2bab77c\ndate=2026-10-31T12:00:00Z\nfile=firmware.bin\nsize={}\nsha256={}\n\
         pack_min=2\npack_max=3\n{extra}",
        data.len(),
        sha256_hex(data)
    )
}

/// Appends the signature line: an Ed25519 signature of every byte before `sig=`.
fn sign(key: &SigningKey, unsigned: &str) -> String {
    format!(
        "{unsigned}sig={}\n",
        hex::encode(key.sign(unsigned.as_bytes()).to_bytes())
    )
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A stand-in for the geolocation service on a local port.
async fn mock_geo(service: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    format!("http://{addr}/json/{{ip}}")
}

#[tokio::test]
async fn healthz() {
    let reply = Server::new().get("/healthz").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.text(), "ok");
}

#[tokio::test]
async fn upload_publish_and_download() {
    let s = Server::new();
    let data = firmware(123);
    let reply = s.upload("x4pro", 123, &data).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    assert_eq!(
        reply.text(),
        format!("sha256={}\nsize=1000\n", sha256_hex(&data))
    );
    assert_eq!(reply.header("content-type"), "text/plain; charset=utf-8");

    let manifest = s.manifest("x4pro", "stable", 123, &data, "notes=First release\n");
    let reply = s.publish("x4pro", "stable", &manifest).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    assert!(reply.text().contains("build 123"));

    let reply = s.get("/v1/manifest/x4pro/stable?build=122").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, manifest.as_bytes());
    assert_eq!(reply.header("content-type"), "text/plain; charset=utf-8");
    assert_eq!(reply.header("cache-control"), "no-cache");

    let reply = s.get("/v1/files/x4pro/123/firmware.bin").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, data);
    assert_eq!(reply.header("content-type"), "application/octet-stream");
    assert_eq!(reply.header("content-length"), "1000");
    assert_eq!(reply.header("etag"), format!("\"{}\"", sha256_hex(&data)));
    assert_eq!(reply.header("accept-ranges"), "bytes");
    assert_eq!(
        reply.header("cache-control"),
        "public, max-age=31536000, immutable"
    );

    // The storage layout.
    assert_eq!(
        fs::read(s.path("files/x4pro/123/firmware.bin")).unwrap(),
        data
    );
    assert_eq!(
        fs::read(s.path("manifests/x4pro/stable.txt")).unwrap(),
        manifest.as_bytes()
    );
    assert_eq!(
        fs::read(s.path("manifests/x4pro/stable/123.txt")).unwrap(),
        manifest.as_bytes()
    );
}

#[tokio::test]
async fn release_files_are_immutable() {
    let s = Server::new();
    let data = firmware(1);
    let first = s.upload("x4pro", 1, &data).await;
    assert_eq!(first.status, StatusCode::CREATED);

    // CI re-runs upload the same bytes again: fine.
    let again = s.upload("x4pro", 1, &data).await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.text(), first.text());

    // Different bytes under the same name are refused and change nothing.
    let other = s.upload("x4pro", 1, b"something else").await;
    assert_eq!(other.status, StatusCode::CONFLICT);
    assert!(other.text().contains("different content"));
    assert_eq!(s.get("/v1/files/x4pro/1/firmware.bin").await.body, data);

    // Other names in the same build are separate files.
    assert_eq!(
        s.put("/v1/files/x4pro/1/KoboRoot.tgz", "tgz").await.status,
        StatusCode::CREATED
    );
    // The recorded digest is not reachable through the API.
    assert_eq!(
        s.get("/v1/files/x4pro/1/.firmware.bin.sha256").await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn range_requests() {
    let s = Server::new();
    let data = firmware(1);
    s.upload("x4pro", 1, &data).await;
    let url = "/v1/files/x4pro/1/firmware.bin";
    let etag = format!("\"{}\"", sha256_hex(&data));

    let reply = s.get_with(url, &[("range", "bytes=2-5")]).await;
    assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(reply.body, data[2..=5]);
    assert_eq!(reply.header("content-range"), "bytes 2-5/1000");
    assert_eq!(reply.header("content-length"), "4");
    assert_eq!(reply.header("etag"), etag);
    assert_eq!(reply.header("accept-ranges"), "bytes");

    let reply = s.get_with(url, &[("range", "bytes=990-")]).await;
    assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(reply.body, data[990..]);
    assert_eq!(reply.header("content-range"), "bytes 990-999/1000");

    let reply = s.get_with(url, &[("range", "bytes=-10")]).await;
    assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(reply.body, data[990..]);

    let reply = s.get_with(url, &[("range", "bytes=995-5000")]).await;
    assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(reply.header("content-range"), "bytes 995-999/1000");
    assert_eq!(reply.body, data[995..]);

    for unsatisfiable in ["bytes=1000-", "bytes=5000-6000", "bytes=5-2", "bytes=-0"] {
        let reply = s.get_with(url, &[("range", unsatisfiable)]).await;
        assert_eq!(
            reply.status,
            StatusCode::RANGE_NOT_SATISFIABLE,
            "{unsatisfiable}"
        );
        assert_eq!(reply.header("content-range"), "bytes */1000");
    }

    // Several ranges are not supported: the whole file instead.
    let reply = s.get_with(url, &[("range", "bytes=0-1,5-6")]).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, data);

    // If-Range: resume only when the partial copy is of this very file.
    let reply = s
        .get_with(url, &[("range", "bytes=10-"), ("if-range", &etag)])
        .await;
    assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(reply.body, data[10..]);
    let reply = s
        .get_with(
            url,
            &[("range", "bytes=10-"), ("if-range", "\"some-other-file\"")],
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, data);
}

#[tokio::test]
async fn head_sends_headers_only() {
    let s = Server::new();
    let data = firmware(1);
    s.upload("x4pro", 1, &data).await;
    let head = |range: Option<&str>| {
        let mut request = Request::head("/v1/files/x4pro/1/firmware.bin");
        if let Some(range) = range {
            request = request.header("range", range);
        }
        request.body(Body::empty()).unwrap()
    };

    let reply = s.send(head(None)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-length"), "1000");
    assert_eq!(reply.header("etag"), format!("\"{}\"", sha256_hex(&data)));
    assert_eq!(reply.header("accept-ranges"), "bytes");
    assert_eq!(
        reply.header("cache-control"),
        "public, max-age=31536000, immutable"
    );
    assert!(reply.body.is_empty());

    let reply = s.send(head(Some("bytes=0-9"))).await;
    assert_eq!(reply.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(reply.header("content-length"), "10");
    assert!(reply.body.is_empty());

    let missing = Request::head("/v1/files/x4pro/2/firmware.bin")
        .body(Body::empty())
        .unwrap();
    assert_eq!(s.send(missing).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn missing_things_are_404() {
    let s = Server::new();
    let reply = s.get("/v1/manifest/x4pro/stable").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(reply.header("content-type"), "text/plain; charset=utf-8");
    assert_eq!(
        s.get("/v1/files/x4pro/1/firmware.bin").await.status,
        StatusCode::NOT_FOUND
    );
    let reply = s.get("/v1/nothing-here").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(reply.text(), "not found\n");
}

#[tokio::test]
async fn uploads_need_the_release_token() {
    let s = Server::new();
    let attempt = |uri: &str, authorization: Option<&str>| {
        let mut request = Request::put(uri);
        if let Some(value) = authorization {
            request = request.header(header::AUTHORIZATION, value);
        }
        request.body(Body::from("data")).unwrap()
    };
    let wrong = [
        None,
        Some("Bearer wrong-token".to_owned()),
        Some(format!("Bearer {TOKEN}x")),
        Some(format!("Basic {TOKEN}")),
        Some(TOKEN.to_owned()),
        Some("Bearer".to_owned()),
    ];
    for authorization in &wrong {
        for uri in [
            "/v1/files/x4pro/1/firmware.bin",
            "/v1/manifest/x4pro/stable",
        ] {
            let reply = s.send(attempt(uri, authorization.as_deref())).await;
            assert_eq!(
                reply.status,
                StatusCode::UNAUTHORIZED,
                "{uri} with {authorization:?}"
            );
            assert_eq!(reply.header("www-authenticate"), "Bearer");
        }
    }
    assert!(!s.path("files/x4pro").exists(), "nothing was stored");

    // The scheme is case-insensitive.
    let reply = s
        .send(attempt(
            "/v1/files/x4pro/1/firmware.bin",
            Some(&format!("bearer {TOKEN}")),
        ))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);

    // Without RELEASE_TOKEN uploads are switched off entirely.
    let disabled = Server::with(|config| config.release_token = None);
    for uri in [
        "/v1/files/x4pro/1/firmware.bin",
        "/v1/manifest/x4pro/stable",
    ] {
        let reply = disabled
            .send(attempt(uri, Some(&format!("Bearer {TOKEN}"))))
            .await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        assert!(reply.text().contains("RELEASE_TOKEN"));
    }
    assert_eq!(disabled.get("/healthz").await.status, StatusCode::OK);
}

#[tokio::test]
async fn bad_path_segments_are_rejected() {
    let s = Server::new();
    let long_name = format!("/v1/files/x4pro/1/{}", "a".repeat(65));
    let long_channel = format!("/v1/manifest/x4pro/{}", "a".repeat(33));
    let uris = [
        "/v1/files/X4PRO/1/firmware.bin",
        "/v1/files/x4_pro/1/firmware.bin",
        "/v1/files/..%2Fmanifests/1/firmware.bin",
        "/v1/files/x4pro/01/firmware.bin",
        "/v1/files/x4pro/+1/firmware.bin",
        "/v1/files/x4pro/-1/firmware.bin",
        "/v1/files/x4pro/abc/firmware.bin",
        "/v1/files/x4pro/4294967296/firmware.bin",
        "/v1/files/x4pro/1/.hidden",
        "/v1/files/x4pro/1/..",
        "/v1/files/x4pro/1/..%2F..%2F..%2Fetc%2Fpasswd",
        "/v1/files/x4pro/1/a%2Fb",
        "/v1/files/x4pro/1/fw%20bin",
        long_name.as_str(),
        "/v1/manifest/x4pro/Stable",
        "/v1/manifest/x4pro/st.able",
        "/v1/manifest/..%2Fx4pro/stable",
        long_channel.as_str(),
    ];
    for uri in uris {
        assert_eq!(
            s.get(uri).await.status,
            StatusCode::BAD_REQUEST,
            "GET {uri}"
        );
        assert_eq!(
            s.put(uri, "x").await.status,
            StatusCode::BAD_REQUEST,
            "PUT {uri}"
        );
    }
    assert_eq!(fs::read_dir(s.path("files")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(s.path("manifests")).unwrap().count(), 0);
    assert!(
        s.checkins().is_empty(),
        "invalid requests are not check-ins"
    );
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
    let s = Server::with(|config| config.max_file_size = 1000);
    assert_eq!(
        s.upload("x4pro", 1, &[7; 1000]).await.status,
        StatusCode::CREATED
    );

    // Streamed, with no Content-Length: refused once the limit is passed.
    let stream = Body::from_stream(ReaderStream::new(std::io::Cursor::new(vec![7u8; 1001])));
    let reply = s.put("/v1/files/x4pro/2/firmware.bin", stream).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!s.path("files/x4pro/2/firmware.bin").exists());
    let leftovers = fs::read_dir(s.path("files/x4pro/2"))
        .map(|dir| dir.count())
        .unwrap_or(0);
    assert_eq!(leftovers, 0, "the partial upload was deleted");

    // A Content-Length over the limit is refused before reading anything.
    let request = Request::put("/v1/files/x4pro/3/firmware.bin")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::CONTENT_LENGTH, "5000")
        .body(Body::from(vec![0u8; 10]))
        .unwrap();
    assert_eq!(s.send(request).await.status, StatusCode::PAYLOAD_TOO_LARGE);

    // Manifests are limited to 4 KiB, what the devices accept.
    let big = format!(
        "rahl-ota 1\nnotes={}\nsig={}\n",
        "x".repeat(4 * 1024),
        "0".repeat(128)
    );
    assert_eq!(
        s.publish("x4pro", "stable", &big).await.status,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[tokio::test]
async fn the_manifest_must_describe_the_uploaded_file() {
    let s = Server::new();
    let data = firmware(10);
    s.upload("x4pro", 10, &data).await;
    let good = unsigned("x4pro", "stable", 10, &data, "");
    let refused = |text: String, expected: &'static str| {
        let manifest = sign(&s.key, &text);
        let s = &s;
        async move {
            let reply = s.publish("x4pro", "stable", &manifest).await;
            assert_eq!(
                reply.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{}",
                reply.text()
            );
            assert!(
                reply.text().contains(expected),
                "{:?} should mention {expected:?}",
                reply.text()
            );
        }
    };

    refused(good.replace("size=1000", "size=999"), "size=999").await;
    refused(
        good.replace(&sha256_hex(&data), &sha256_hex(b"other")),
        "sha256",
    )
    .await;
    refused(
        good.replace("file=firmware.bin", "file=other.bin"),
        "has not been uploaded",
    )
    .await;
    refused(
        unsigned("x4pro", "stable", 11, &data, ""),
        "files/x4pro/11/firmware.bin has not been uploaded",
    )
    .await;

    // The device and channel inside must match the URL.
    let manifest = sign(&s.key, &good);
    let reply = s.publish("kobo", "stable", &manifest).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.text().contains("x4pro/stable, not kobo/stable"),
        "{}",
        reply.text()
    );
    assert_eq!(
        s.publish("x4pro", "beta", &manifest).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    assert_eq!(
        s.get("/v1/manifest/x4pro/stable").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        s.publish("x4pro", "stable", &manifest).await.status,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn malformed_manifests_are_rejected() {
    let s = Server::new();
    let data = firmware(1);
    s.upload("x4pro", 1, &data).await;
    let good = s.manifest("x4pro", "stable", 1, &data, "");
    let bad = [
        String::new(),
        "hello".to_owned(),
        good.replace('\n', "\r\n"),
        good.replacen("rahl-ota 1", "rahl-ota 2", 1),
        good.replace("build=1\n", "build=1\nbuild=2\n"),
        good.replace("version=0.2.1\n", ""),
        format!("{good}notes=after the signature\n"),
    ];
    for text in bad {
        let reply = s.publish("x4pro", "stable", &text).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{text:?}");
        assert!(
            reply.text().starts_with("invalid manifest: "),
            "{}",
            reply.text()
        );
    }
    assert_eq!(
        s.publish("x4pro", "stable", &good).await.status,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn signatures_are_verified_when_a_key_is_configured() {
    let s = Server::new();
    let data = firmware(3);
    s.upload("x4pro", 3, &data).await;
    let text = unsigned("x4pro", "stable", 3, &data, "notes=hello\n");

    let other_key = SigningKey::from_bytes(&[7; 32]);
    let reply = s.publish("x4pro", "stable", &sign(&other_key, &text)).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.text().contains("signature does not verify"),
        "{}",
        reply.text()
    );

    let tampered = sign(&s.key, &text).replace("notes=hello", "notes=hullo");
    assert_eq!(
        s.publish("x4pro", "stable", &tampered).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let reply = s.publish("x4pro", "stable", &text).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(reply.text().contains("sig="), "{}", reply.text());

    assert_eq!(
        s.get("/v1/manifest/x4pro/stable").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        s.publish("x4pro", "stable", &sign(&s.key, &text))
            .await
            .status,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn without_a_key_signatures_are_required_but_not_checked() {
    let s = Server::with(|config| config.public_key = None);
    let data = firmware(3);
    s.upload("x4pro", 3, &data).await;
    let text = unsigned("x4pro", "stable", 3, &data, "");
    assert_eq!(
        s.publish("x4pro", "stable", &text).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let unverified = format!("{text}sig={}\n", "ab".repeat(64));
    assert_eq!(
        s.publish("x4pro", "stable", &unverified).await.status,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn builds_only_move_forward() {
    let s = Server::new();
    let five = s.release("x4pro", "stable", 5).await;

    let data = firmware(4);
    s.upload("x4pro", 4, &data).await;
    let four = s.manifest("x4pro", "stable", 4, &data, "");
    let reply = s.publish("x4pro", "stable", &four).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("?force=1"), "{}", reply.text());
    assert_eq!(
        s.get("/v1/manifest/x4pro/stable").await.body,
        five.as_bytes()
    );

    // Publishing the identical manifest again is a no-op.
    let reply = s.publish("x4pro", "stable", &five).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.text().contains("already published"));

    // The same build with different content is refused, even with force.
    let changed = s.manifest("x4pro", "stable", 5, &firmware(5), "notes=changed\n");
    assert_eq!(
        s.publish("x4pro", "stable", &changed).await.status,
        StatusCode::CONFLICT
    );
    let reply = s.put("/v1/manifest/x4pro/stable?force=1", changed).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);

    // A rollback needs ?force=1.
    let reply = s
        .put("/v1/manifest/x4pro/stable?force=1", four.clone())
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    assert_eq!(
        s.get("/v1/manifest/x4pro/stable").await.body,
        four.as_bytes()
    );

    // And forward again as usual. Channels are independent.
    s.release("x4pro", "stable", 6).await;
    s.release("x4pro", "beta", 2).await;
}

#[tokio::test]
async fn publishing_prunes_old_builds() {
    let s = Server::new(); // keeps three builds per device
    s.release("x4pro", "stable", 1).await;
    s.release("kobo", "stable", 1).await;
    for build in 2..=6 {
        s.release("x4pro", "beta", build).await;
    }
    // The newest three, plus build 1, which stable still points at.
    assert_eq!(s.builds_on_disk("x4pro"), [1, 4, 5, 6]);
    assert_eq!(s.builds_on_disk("kobo"), [1], "other devices are untouched");

    // A build uploaded but not yet published counts among the newest.
    assert_eq!(
        s.upload("x4pro", 7, &firmware(7)).await.status,
        StatusCode::CREATED
    );
    s.release("x4pro", "beta", 8).await;
    assert_eq!(s.builds_on_disk("x4pro"), [1, 6, 7, 8]);
    assert_eq!(
        s.get("/v1/files/x4pro/4/firmware.bin").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        s.get("/v1/files/x4pro/1/firmware.bin").await.status,
        StatusCode::OK
    );

    // Manifest history is kept in full.
    for build in [2, 3, 4, 5, 6, 8] {
        assert!(
            s.path(&format!("manifests/x4pro/beta/{build}.txt"))
                .is_file(),
            "{build}"
        );
    }
}

#[tokio::test]
async fn time_without_geo() {
    let s = Server::new();
    let before = unix_now();
    let reply = s.get_with("/v1/time", &[("x-real-ip", "8.8.8.8")]).await;
    let after = unix_now();
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), "text/plain; charset=utf-8");
    assert_eq!(reply.header("cache-control"), "no-store");

    let lines: Vec<&str> = reply.text().lines().collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    let unix: u64 = lines[0].strip_prefix("unix=").unwrap().parse().unwrap();
    let ms: u64 = lines[1].strip_prefix("ms=").unwrap().parse().unwrap();
    assert!((before..=after).contains(&unix));
    assert_eq!(ms / 1000, unix);
}

#[tokio::test]
async fn time_with_geo_lookup() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let service = Router::new().route(
        "/json/{ip}",
        get(move |Path(ip): Path<String>| {
            counter.fetch_add(1, Ordering::SeqCst);
            async move {
                match ip.as_str() {
                    "8.8.8.8" => r#"{"status":"success","timezone":"America/Edmonton"}"#,
                    "9.9.9.9" => r#"{"status":"success","timezone":"Asia/Karachi"}"#,
                    _ => r#"{"status":"fail","message":"reserved range"}"#,
                }
            }
        }),
    );
    let url = mock_geo(service).await;

    // A fake zone database with one TZif v2 file.
    let zoneinfo = tempfile::tempdir().unwrap();
    fs::create_dir(zoneinfo.path().join("America")).unwrap();
    let mut tzif = b"TZif2".to_vec();
    tzif.extend_from_slice(&[0; 39]);
    tzif.extend_from_slice(b"\nMST7MDT,M3.2.0,M11.1.0\n");
    fs::write(zoneinfo.path().join("America/Edmonton"), tzif).unwrap();

    let zoneinfo_dir = zoneinfo.path().to_owned();
    let s = Server::with(|config| {
        config.geoip_url = Some(url);
        config.zoneinfo_dir = zoneinfo_dir;
    });
    let time = |headers: &'static [(&'static str, &'static str)]| {
        let s = &s;
        async move {
            let reply = s.get_with("/v1/time", headers).await;
            assert_eq!(reply.status, StatusCode::OK);
            reply
                .text()
                .lines()
                .skip(2)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        }
    };
    let edmonton = ["tz=America/Edmonton", "posix=MST7MDT,M3.2.0,M11.1.0"];

    assert_eq!(time(&[("x-real-ip", "8.8.8.8")]).await, edmonton);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    // Answers are cached per address, whichever way it is written.
    assert_eq!(time(&[("x-real-ip", "8.8.8.8")]).await, edmonton);
    assert_eq!(
        time(&[("x-forwarded-for", "::ffff:8.8.8.8, 10.0.0.1")]).await,
        edmonton
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // A zone without a zone file still gives tz, just no posix line.
    assert_eq!(time(&[("x-real-ip", "9.9.9.9")]).await, ["tz=Asia/Karachi"]);
    // The service knows nothing: no zone.
    assert!(time(&[("x-forwarded-for", "1.1.1.1, 10.0.0.1")])
        .await
        .is_empty());
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    // Private addresses are never looked up; X-Real-IP wins over X-Forwarded-For.
    assert!(time(&[
        ("x-real-ip", "192.168.1.20"),
        ("x-forwarded-for", "8.8.4.4")
    ])
    .await
    .is_empty());
    assert!(time(&[]).await.is_empty());
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn geo_lookups_pause_when_the_rate_limit_is_reached() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let service = Router::new().route(
        "/json/{ip}",
        get(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            async {
                // ip-api.com's way of saying "no more requests for 60 s".
                (
                    [("x-rl", "0"), ("x-ttl", "60")],
                    r#"{"status":"success","timezone":"UTC"}"#,
                )
            }
        }),
    );
    let url = mock_geo(service).await;
    let s = Server::with(|config| config.geoip_url = Some(url));

    let reply = s.get_with("/v1/time", &[("x-real-ip", "8.8.8.8")]).await;
    assert!(reply.text().contains("tz=UTC\n"));
    let reply = s.get_with("/v1/time", &[("x-real-ip", "1.1.1.1")]).await;
    assert!(!reply.text().contains("tz="));
    assert_eq!(hits.load(Ordering::SeqCst), 1, "no request while paused");
}

#[tokio::test]
async fn releases_lists_every_current_manifest() {
    let s = Server::new();
    assert_eq!(s.get("/v1/releases").await.text(), "[]");

    s.release("x4pro", "stable", 3).await;
    let data = firmware(7);
    s.upload("kobo", 7, &data).await;
    let manifest = s.manifest("kobo", "beta", 7, &data, "notes=Kobo test build\n");
    assert_eq!(
        s.publish("kobo", "beta", &manifest).await.status,
        StatusCode::CREATED
    );

    let reply = s.get("/v1/releases").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), "application/json");
    let releases: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(
        releases,
        json!([
            {"device": "kobo", "channel": "beta", "build": 7, "version": "0.2.7",
             "date": "2026-10-31T12:00:00Z", "commit": "2bab77c", "size": 1000, "notes": "Kobo test build"},
            {"device": "x4pro", "channel": "stable", "build": 3, "version": "0.2.3",
             "date": "2026-10-31T12:00:00Z", "commit": "2bab77c", "size": 1000, "notes": null},
        ])
    );
}

#[tokio::test]
async fn manifest_requests_are_logged_as_checkins() {
    let s = Server::new();
    // Logged even when nothing is published yet.
    let headers = [
        ("user-agent", "Rahl-X4/0.2.41"),
        ("x-real-ip", "203.0.113.7"),
    ];
    assert_eq!(
        s.get_with("/v1/manifest/x4pro/stable?build=41", &headers)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    s.get("/v1/manifest/kobo/beta?build=abc").await;

    let log = s.checkins();
    assert_eq!(log.len(), 2);
    let t = log[0]["t"].as_str().unwrap();
    assert!(t.len() == 20 && t.ends_with('Z'), "{t}");
    assert_eq!(log[0]["device"], "x4pro");
    assert_eq!(log[0]["channel"], "stable");
    assert_eq!(log[0]["build"], 41);
    assert_eq!(log[0]["ip"], "203.0.113.7");
    assert_eq!(log[0]["ua"], "Rahl-X4/0.2.41");
    assert_eq!(
        log[1]["build"],
        serde_json::Value::Null,
        "an unreadable build is logged as null"
    );
    assert_eq!(log[1]["ip"], serde_json::Value::Null);
    assert_eq!(log[1]["ua"], serde_json::Value::Null);

    // Without proxy headers the TCP peer is the address.
    let peer = SocketAddr::from(([198, 51, 100, 9], 40_000));
    let router = s.router.clone().layer(MockConnectInfo(peer));
    send(
        &router,
        Request::get("/v1/manifest/x4pro/stable")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(s.checkins()[2]["ip"], "198.51.100.9");

    // The status page still shows them after a restart.
    let mut config = Config::new(s.dir.path());
    config.keep_builds = 3;
    let restarted = app(AppState::new(config).unwrap());
    let page = send(&restarted, Request::get("/").body(Body::empty()).unwrap()).await;
    assert!(page.text().contains("Rahl-X4/0.2.41"));
}

#[tokio::test]
async fn installer_reports_are_logged_and_counted() {
    let s = Server::new();
    let post = |body: &str, ip: &str| {
        Request::post("/v1/installer")
            .header("content-type", "application/json")
            .header("x-real-ip", ip)
            .header("user-agent", "Mozilla/5.0")
            .body(Body::from(body.to_owned()))
            .unwrap()
    };
    for (body, ip) in [
        (r#"{"step":"connect","ok":true}"#, "203.0.113.1"),
        (
            r#"{"step":"install","ok":false,"error":"<b>Timeout</b> on aa:bb:cc:dd:ee:ff"}"#,
            "203.0.113.1",
        ),
        (
            r#"{"step":"install","ok":true,"device":"x4pro","build":201}"#,
            "203.0.113.1",
        ),
        (
            r#"{"step":"install","ok":true,"device":"x4c","build":201}"#,
            "203.0.113.2",
        ),
    ] {
        assert_eq!(s.send(post(body, ip)).await.status, StatusCode::NO_CONTENT);
    }
    for bad in [
        r#"{"step":"format","ok":true}"#,
        r#"{"step":"install","ok":true,"device":"../x"}"#,
        r#"{"step":"install","ok":true,"mac":"aa:bb:cc:dd:ee:ff"}"#,
        r#"{"step":"install"}"#,
        "not json",
    ] {
        let reply = s.send(post(bad, "203.0.113.3")).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{bad}");
    }

    let text = fs::read_to_string(s.path("installer.jsonl")).unwrap();
    let log: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(log.len(), 4);
    assert_eq!(log[2]["device"], "x4pro");
    assert_eq!(log[2]["build"], 201);
    assert_eq!(log[2]["ip"], "203.0.113.1");
    assert_eq!(
        log[1]["error"], "<b>Timeout</b> on <mac>",
        "MACs are redacted"
    );
    // Without an address, a report is logged but adds no address.
    let no_ip = Request::post("/v1/installer")
        .body(Body::from(r#"{"step":"card","ok":true}"#))
        .unwrap();
    assert_eq!(s.send(no_ip).await.status, StatusCode::NO_CONTENT);

    // A device check-in, a browser's and a dev tool's; only the device counts.
    let tool = [
        ("user-agent", "rahl-fetch-release"),
        ("x-real-ip", "203.0.113.5"),
    ];
    s.get_with("/v1/manifest/x4pro/stable?build=201", &tool)
        .await;
    let device = [
        ("user-agent", "rahl-x4/0.2.201"),
        ("x-real-ip", "203.0.113.2"),
    ];
    s.get_with("/v1/manifest/x4c/stable?build=201", &device)
        .await;
    let browser = [("user-agent", "Mozilla/5.0"), ("x-real-ip", "203.0.113.4")];
    s.get_with("/v1/manifest/x4pro/stable", &browser).await;

    let html = s.get("/").await.text().to_owned();
    assert!(html.contains("Devices running Raḥl"), "{html}");
    assert!(
        html.contains("<tr><td>x4c</td><td class=\"num\">1</td><td class=\"num\">1</td>"),
        "{html}"
    );
    assert!(
        !html.contains("<tr><td>x4pro</td><td class=\"num\">"),
        "{html}"
    );
    assert!(html.contains("<tr><td>install</td><td class=\"num\">2</td><td class=\"num\">1</td><td class=\"num\">2</td></tr>"), "{html}");
    assert!(html.contains("<tr><td>card</td><td class=\"num\">1</td><td class=\"num\">0</td><td class=\"num\">0</td></tr>"), "{html}");
    assert!(html.contains("&lt;b&gt;Timeout&lt;/b&gt; on &lt;mac&gt;") && !html.contains("<b>"));
    assert!(!html.contains("aa:bb:cc"));
    assert!(html.contains("203.0.113.x") && !html.contains("203.0.113.1<"));
}

#[tokio::test]
async fn the_status_page_escapes_everything() {
    let s = Server::new();
    let data = firmware(9);
    s.upload("x4pro", 9, &data).await;
    let notes = "notes=<script>alert(\"hi\")</script> & 'more'\n";
    let reply = s
        .publish(
            "x4pro",
            "stable",
            &s.manifest("x4pro", "stable", 9, &data, notes),
        )
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let headers = [
        ("user-agent", "<img src=x onerror=alert(1)>"),
        ("x-real-ip", "198.51.100.23"),
    ];
    s.get_with("/v1/manifest/x4pro/stable?build=8", &headers)
        .await;

    let reply = s.get("/").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), "text/html; charset=utf-8");
    assert!(reply
        .header("content-security-policy")
        .starts_with("default-src 'none'"));
    let html = reply.text();
    assert!(
        html.contains("&lt;script&gt;alert(&quot;hi&quot;)&lt;/script&gt; &amp; &#39;more&#39;"),
        "{html}"
    );
    assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
    assert!(!html.contains("<script") && !html.contains("<img"));
    // The public page shows only the network part of an address.
    assert!(html.contains("198.51.100.x") && !html.contains("198.51.100.23"));
    assert!(html.contains("0.2.9"));
}

#[tokio::test]
async fn the_web_installer_is_served() {
    let s = Server::new();
    let page = s.get("/flash").await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.header("content-type"), "text/html; charset=utf-8");
    let csp = page.header("content-security-policy");
    assert!(csp.starts_with("default-src 'none'"));
    assert!(csp.contains("script-src 'self'") && csp.contains("connect-src 'self'"));
    // Every script and stylesheet the page names is served from /flash/.
    let html = page.text().to_string();
    for name in [
        "app.js",
        "core.js",
        "style.css",
        "esptool.js",
        "spark-md5.js",
        "fflate.js",
        "NOTICE",
        "LICENSE.esptool-js",
        "LICENSE.fflate",
        "LICENSE.spark-md5",
    ] {
        let reply = s.get(&format!("/flash/{name}")).await;
        assert_eq!(reply.status, StatusCode::OK, "{name}");
        assert_eq!(reply.header("x-content-type-options"), "nosniff");
        assert!(!reply.body.is_empty(), "{name}");
    }
    // The Picco's page: the same files, for another device.
    let picco = s.get("/flash/picco").await;
    assert_eq!(picco.status, StatusCode::OK);
    assert_eq!(picco.header("content-security-policy"), csp);
    let picco = picco.text().to_string();
    assert!(html.contains("<body data-device=\"x4\">"));
    assert!(picco.contains("<body data-device=\"picco\">"));
    let html = html + &picco;
    for src in html
        .split("src=\"")
        .skip(1)
        .chain(html.split("href=\"/flash/").skip(1))
    {
        let path = src.split('"').next().unwrap();
        let path = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/flash/{path}")
        };
        assert_eq!(s.get(&path).await.status, StatusCode::OK, "{path}");
    }
    assert_eq!(s.get("/flash/nope.js").await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        s.get("/flash/..%2Fmain.rs").await.status,
        StatusCode::NOT_FOUND
    );
}
