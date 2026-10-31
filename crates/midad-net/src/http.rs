//! A small HTTP/1.1 client for one job: GET from the update server.
//!
//! One request per connection (`Connection: close`), `Content-Length`,
//! chunked or close-delimited bodies, an optional `Range` start, timeouts
//! on every socket operation. TLS is rustls with the RustCrypto provider and
//! Mozilla's root store, so the Kobo's static ARMv7 binary needs no C code.
//!
//! Certificates are checked as usual except for one thing: a device whose
//! clock was never set (a Kobo RTC that reads 2011) would reject every
//! certificate as "not yet valid", so the check uses the later of the clock
//! and [`midad_ota::TIME_FLOOR`]. Everything installed is also signed (see
//! `midad-ota`), so TLS is not the only line of defence.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme, StreamOwned};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// Path prefix without a trailing slash ("" for the root).
    pub prefix: String,
}

impl Url {
    /// `https://host[:port][/prefix]` or `http://…`.
    pub fn parse(s: &str) -> Option<Url> {
        let (tls, rest) = match s.strip_prefix("https://") {
            Some(r) => (true, r),
            None => (false, s.strip_prefix("http://")?),
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.contains(']') || h.ends_with(']') => (h, p.parse().ok()?),
            _ => (authority, if tls { 443 } else { 80 }),
        };
        if host.is_empty() || host.chars().any(|c| c.is_whitespace()) {
            return None;
        }
        Some(Url { tls, host: host.trim_start_matches('[').trim_end_matches(']').to_string(), port, prefix: path.trim_end_matches('/').to_string() })
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Tls(String),
    /// The server answered, but not with what we asked for.
    Status(u16),
    Protocol(&'static str),
    TooLarge,
    Cancelled,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Tls(e) => write!(f, "TLS: {e}"),
            Error::Status(s) => write!(f, "server answered {s}"),
            Error::Protocol(p) => write!(f, "bad HTTP response ({p})"),
            Error::TooLarge => write!(f, "response too large"),
            Error::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        // rustls reports its own failures as InvalidData with the TLS error inside.
        if e.kind() == io::ErrorKind::InvalidData {
            Error::Tls(e.to_string())
        } else {
            Error::Io(e)
        }
    }
}

/// Certificate checks with a clock floor (see the module docs).
#[derive(Debug)]
struct FloorVerifier {
    inner: Arc<WebPkiServerVerifier>,
    floor: UnixTime,
}

impl ServerCertVerifier for FloorVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let now = if now.as_secs() < self.floor.as_secs() { self.floor } else { now };
        self.inner.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn tls_config() -> Result<Arc<ClientConfig>, Error> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(c) = CONFIG.get() {
        return Ok(c.clone());
    }
    let provider = Arc::new(rustls_rustcrypto::provider());
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // Let's Encrypt's 2025 roots, which Railway's chain leads to (cross-signed
    // to ISRG X1 and X2 today); in case a later chain stops at them.
    for der in [&include_bytes!("../certs/root-ye.der")[..], &include_bytes!("../certs/root-yr.der")[..]] {
        let _ = roots.add(rustls::pki_types::CertificateDer::from(der.to_vec()));
    }
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build().map_err(|e| Error::Tls(e.to_string()))?;
    let verifier = Arc::new(FloorVerifier { inner, floor: UnixTime::since_unix_epoch(Duration::from_secs(midad_ota::TIME_FLOOR as u64)) });
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(CONFIG.get_or_init(|| Arc::new(config)).clone())
}

/// A blocking byte stream: plain TCP or TLS over it.
enum Conn {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(s) => match s.read(buf) {
                // A server that closes without close_notify after a
                // complete body is common; callers that know the length
                // stop before this, the rest treat it as the end.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
                r => r,
            },
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(s) => s.flush(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Client {
    pub base: Url,
    pub user_agent: String,
    pub timeout: Duration,
}

/// Status line and headers of a response.
#[derive(Debug, Clone, Default)]
pub struct Head {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

enum Body {
    Length(u64),
    Chunked,
    UntilClose,
}

impl Client {
    pub fn new(base: &str, user_agent: &str) -> Option<Client> {
        Some(Client { base: Url::parse(base)?, user_agent: user_agent.to_string(), timeout: Duration::from_secs(20) })
    }

    fn connect(&self) -> Result<Conn, Error> {
        let addrs: Vec<_> = (self.base.host.as_str(), self.base.port).to_socket_addrs()?.collect();
        let mut last = io::Error::new(io::ErrorKind::NotFound, format!("{} has no address", self.base.host));
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, self.timeout) {
                Ok(tcp) => {
                    tcp.set_read_timeout(Some(self.timeout))?;
                    tcp.set_write_timeout(Some(self.timeout))?;
                    let _ = tcp.set_nodelay(true);
                    if !self.base.tls {
                        return Ok(Conn::Plain(tcp));
                    }
                    let name = ServerName::try_from(self.base.host.clone()).map_err(|_| Error::Protocol("host name"))?;
                    let conn = ClientConnection::new(tls_config()?, name).map_err(|e| Error::Tls(e.to_string()))?;
                    return Ok(Conn::Tls(Box::new(StreamOwned::new(conn, tcp))));
                }
                Err(e) => last = e,
            }
        }
        Err(Error::Io(last))
    }

    /// Send `GET {prefix}{path}` and read the head; the body is left in
    /// the returned reader.
    fn request(&self, path: &str, range_from: u64) -> Result<(Head, BufReader<Conn>, Body), Error> {
        let mut conn = self.connect()?;
        let mut req = format!(
            "GET {}{} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n",
            self.base.prefix, path, self.base.host, self.user_agent
        );
        if range_from > 0 {
            req.push_str(&format!("Range: bytes={range_from}-\r\n"));
        }
        req.push_str("\r\n");
        conn.write_all(req.as_bytes())?;
        conn.flush()?;
        let mut r = BufReader::with_capacity(16 * 1024, conn);
        let mut line = String::new();
        r.read_line(&mut line)?;
        let mut parts = line.split_whitespace();
        let version = parts.next().ok_or(Error::Protocol("status line"))?;
        if !version.starts_with("HTTP/1.") {
            return Err(Error::Protocol("status line"));
        }
        let status: u16 = parts.next().and_then(|s| s.parse().ok()).ok_or(Error::Protocol("status code"))?;
        let mut head = Head { status, headers: Vec::new() };
        let mut total = line.len();
        loop {
            line.clear();
            let n = r.read_line(&mut line)?;
            total += n;
            if n == 0 || total > 32 * 1024 {
                return Err(Error::Protocol("headers"));
            }
            let l = line.trim_end_matches(['\r', '\n']);
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                head.headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        let body = if head.header("transfer-encoding").map(|v| v.to_ascii_lowercase().contains("chunked")).unwrap_or(false) {
            Body::Chunked
        } else if let Some(n) = head.header("content-length").and_then(|v| v.parse().ok()) {
            Body::Length(n)
        } else {
            Body::UntilClose
        };
        Ok((head, r, body))
    }

    /// GET a small resource whole (at most `max` bytes). Non-2xx statuses
    /// are errors.
    pub fn get(&self, path: &str, max: usize) -> Result<(Head, Vec<u8>), Error> {
        let mut out = Vec::new();
        let head = self.stream(path, 0, |chunk| {
            if out.len() + chunk.len() > max {
                return Err(Error::TooLarge);
            }
            out.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok((head, out))
    }

    /// GET with the body handed to `sink` in pieces as it arrives. With
    /// `range_from > 0` asks for the rest of a file from that offset (the
    /// server must answer 206). `sink` returning an error stops the
    /// transfer with that error.
    pub fn stream(&self, path: &str, range_from: u64, mut sink: impl FnMut(&[u8]) -> Result<(), Error>) -> Result<Head, Error> {
        let (head, mut r, body) = self.request(path, range_from)?;
        let ok = if range_from > 0 { head.status == 206 } else { (200..300).contains(&head.status) };
        if !ok {
            return Err(Error::Status(head.status));
        }
        let mut buf = vec![0u8; 16 * 1024];
        match body {
            Body::Length(mut left) => {
                while left > 0 {
                    let want = (left as usize).min(buf.len());
                    let n = r.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(Error::Protocol("body ended early"));
                    }
                    sink(&buf[..n])?;
                    left -= n as u64;
                }
            }
            Body::UntilClose => loop {
                let n = r.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                sink(&buf[..n])?;
            },
            Body::Chunked => loop {
                let mut size_line = String::new();
                r.read_line(&mut size_line)?;
                let hex = size_line.trim().split(';').next().unwrap_or("");
                let mut left = u64::from_str_radix(hex, 16).map_err(|_| Error::Protocol("chunk size"))?;
                if left == 0 {
                    break;
                }
                while left > 0 {
                    let want = (left as usize).min(buf.len());
                    let n = r.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(Error::Protocol("chunk ended early"));
                    }
                    sink(&buf[..n])?;
                    left -= n as u64;
                }
                let mut crlf = [0u8; 2];
                r.read_exact(&mut crlf)?;
            },
        }
        Ok(head)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn urls() {
        let u = Url::parse("https://midad.up.railway.app").unwrap();
        assert_eq!((u.tls, u.host.as_str(), u.port, u.prefix.as_str()), (true, "midad.up.railway.app", 443, ""));
        let u = Url::parse("http://127.0.0.1:8080/ota/").unwrap();
        assert_eq!((u.tls, u.host.as_str(), u.port, u.prefix.as_str()), (false, "127.0.0.1", 8080, "/ota"));
        assert!(Url::parse("ftp://x").is_none());
        assert!(Url::parse("https://").is_none());
        assert!(Url::parse("http://a:notaport").is_none());
    }

    /// Serve canned responses over plain TCP and read them back.
    fn serve(responses: Vec<&'static [u8]>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || {
            for resp in responses {
                let (mut s, _) = l.accept().unwrap();
                let mut req = [0u8; 2048];
                let _ = s.read(&mut req);
                s.write_all(resp).unwrap();
            }
        });
        port
    }

    #[test]
    fn bodies() {
        let port = serve(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n4;x=y\r\ndefg\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\n\r\nuntil close",
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort",
            b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n01234567890123456789",
        ]);
        let c = Client::new(&format!("http://127.0.0.1:{port}"), "test").unwrap();
        assert_eq!(c.get("/a", 100).unwrap().1, b"hello");
        assert_eq!(c.get("/b", 100).unwrap().1, b"abcdefg");
        assert_eq!(c.get("/c", 100).unwrap().1, b"until close");
        assert!(matches!(c.get("/d", 100), Err(Error::Status(404))));
        assert!(matches!(c.get("/e", 200), Err(Error::Protocol(_))));
        assert!(matches!(c.get("/f", 10), Err(Error::TooLarge)));
    }
}
