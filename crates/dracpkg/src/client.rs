//! Repository client for dracpkg (Phase 6, M3).
//!
//! `dracpkg update` fetches the signed per-arch index from the repo
//! and caches it only after the Ed25519 signature verifies;
//! `search` / `show` / `download` work off the cached index, which
//! is re-verified on every use. A failed update never touches the
//! previous cache, so a bad fetch cannot poison the client — it
//! fails closed and the old index stays in place.
//!
//! Transports: `file://` reads a local tree, `http://` is a small
//! native client below (no TLS — that is what `curl` is for), and
//! `https://` shells out to `curl` with a fixed argv (design
//! decision 2's pattern: the trust boundary is the signature +
//! hash checks in this crate, not the transport). Downloads are
//! checked against the index sha256 + size, and the package
//! signature is verified before the file is placed in the cache.
//!
//! Size caps everywhere: index 1 MiB (`repo::MAX_INDEX_BYTES`),
//! HTTP headers 64 KiB, a downloaded package 512 MiB, and a
//! `Content-Length` over the body cap is rejected before any
//! allocation. The HTTP parser is fuzzed (`tests/fuzz_http.rs`).

use crate::crypto::sha256_hex;
use crate::ed25519;
use crate::groups::{self, Group};
use crate::manifest::Arch;
use crate::package;
use crate::repo::{self, IndexPackage, RepoIndex};
use crate::version::Version;
use std::fs;
use std::io::{Read, Write};
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Default repo base URL (the live Vercel repo tree root; the
/// channel and arch are path segments below it).
pub const DEFAULT_REPO_BASE: &str = "https://dracos-repo.vercel.app";

/// Default channel.
pub const DEFAULT_CHANNEL: &str = "stable";

/// Default repo public key location in a dracOS image.
pub const DEFAULT_PUBKEY_PATH: &str = "/usr/share/dracpkg/dracos-repo-signing.pub";

/// Default client state directory (overridden by `$DRACPKG_STATE`).
pub const DEFAULT_STATE_DIR: &str = "/var/lib/dracpkg";

/// Maximum HTTP header section (status line + headers).
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Maximum body a single fetch may return (index is 1 MiB; a
/// package download may be large, but 512 MiB bounds a malicious
/// server that streams forever).
pub const MAX_BODY_BYTES: u64 = 512 * 1024 * 1024;

/// Network timeout per read/write on the native HTTP client, and
/// `--max-time` for curl.
pub const FETCH_TIMEOUT_SECS: u64 = 60;

/// Maximum HTTP redirects followed (across schemes too — an
/// http:// URL that redirects to https:// is fetched via curl).
pub const MAX_REDIRECTS: usize = 5;

// ---------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    File,
    Http,
    Https,
}

/// A parsed fetch URL. For `file://` only `path` is meaningful.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub scheme: Scheme,
    pub host: String,
    pub port: u16,
    /// Request path (starts with `/` for http/https); for file://
    /// this is the filesystem path.
    pub path: String,
}

fn valid_host_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'.'
}

/// Parse a fetch URL: `file://`, `http://`, `https://` only.
/// Rejects userinfo, fragments, control characters, bad ports and
/// empty hosts/paths. The path keeps any `?query` — it is passed
/// through verbatim to the server.
pub fn parse_url(text: &str) -> Result<Url, String> {
    if text.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("URL contains control characters".to_string());
    }
    if text.contains('#') {
        return Err("URL fragments are not sent to the server".to_string());
    }
    let (scheme, rest) = if let Some(r) = text.strip_prefix("file://") {
        (Scheme::File, r)
    } else if let Some(r) = text.strip_prefix("http://") {
        (Scheme::Http, r)
    } else if let Some(r) = text.strip_prefix("https://") {
        (Scheme::Https, r)
    } else {
        return Err(format!(
            "unsupported URL scheme in {text:?} (want file://, http:// or https://)"
        ));
    };
    if scheme == Scheme::File {
        let mut path = rest;
        if let Some(p) = path.strip_prefix("localhost") {
            path = p;
        }
        if path.is_empty() {
            return Err("file:// URL has no path".to_string());
        }
        return Ok(Url {
            scheme,
            host: String::new(),
            port: 0,
            path: path.to_string(),
        });
    }
    // Split authority from path.
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("URL has no host".to_string());
    }
    if authority.contains('@') {
        return Err("URL userinfo is not supported".to_string());
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        // IPv6 literal: [::1] or [::1]:8080.
        let close = bracketed
            .find(']')
            .ok_or("URL has an unterminated IPv6 literal")?;
        let host = &bracketed[..close];
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            return Err("URL has a bad IPv6 literal".to_string());
        }
        let rest = &bracketed[close + 1..];
        let port = if let Some(p) = rest.strip_prefix(':') {
            parse_port(p)?
        } else if rest.is_empty() {
            default_port(scheme)
        } else {
            return Err(format!("URL has trailing data after IPv6 host: {rest:?}"));
        };
        (format!("[{host}]"), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        // A ':' means an explicit port — unless the host part is
        // empty (":80") or the port part is not numeric.
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            if p.is_empty() {
                return Err("URL has an empty port".to_string());
            }
            return Err(format!("URL has a bad port {p:?}"));
        }
        (h.to_string(), parse_port(p)?)
    } else {
        (authority.to_string(), default_port(scheme))
    };
    if host.is_empty()
        || (!host.starts_with('[') && !host.bytes().all(valid_host_char))
        || host.starts_with('-')
        || host.ends_with('-')
    {
        return Err(format!("URL has a bad host {host:?}"));
    }
    if path.is_empty() {
        return Err("URL has an empty path".to_string());
    }
    Ok(Url {
        scheme,
        host,
        port,
        path: path.to_string(),
    })
}

fn default_port(scheme: Scheme) -> u16 {
    match scheme {
        Scheme::Http => 80,
        Scheme::Https => 443,
        Scheme::File => 0,
    }
}

fn parse_port(text: &str) -> Result<u16, String> {
    let n: u32 = text
        .parse()
        .map_err(|_| format!("URL has a bad port {text:?}"))?;
    if n == 0 || n > 65535 {
        return Err(format!("URL port {n} is out of range"));
    }
    Ok(n as u16)
}

// ---------------------------------------------------------------------------
// Native HTTP client (http:// only)
// ---------------------------------------------------------------------------

/// A parsed HTTP response: status, headers (lower-cased names,
/// values trimmed), and the body bytes.
#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// First header value for a case-insensitive name, if any.
    pub fn header(&self, name: &str) -> Option<&str> {
        let want = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == want)
            .map(|(_, v)| v.as_str())
    }
}

/// Split a byte slice into lines, accepting CRLF or bare LF. The
/// returned lines exclude the terminator. A final unterminated
/// line is returned as-is.
fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let mut end = i;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            out.push(&bytes[start..end]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        out.push(&bytes[start..]);
    }
    out
}

/// Parse a complete HTTP response (headers + body) from raw bytes.
/// The header section must end with a blank line; the body is then
/// decoded per `Content-Length` / `Transfer-Encoding: chunked` /
/// close-delimited rules. Anything inconsistent is an error, never
/// a silent truncation.
pub fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, String> {
    // Find the end of the header section: "\r\n\r\n" or "\n\n".
    let mut header_end: Option<usize> = None;
    let mut i = 0;
    while i + 3 < raw.len() {
        if &raw[i..i + 4] == b"\r\n\r\n" {
            header_end = Some(i + 4);
            break;
        }
        i += 1;
    }
    if header_end.is_none() {
        // Bare-LF form.
        let mut j = 0;
        while j + 1 < raw.len() {
            if &raw[j..j + 2] == b"\n\n" {
                header_end = Some(j + 2);
                break;
            }
            j += 1;
        }
    }
    let header_end = header_end.ok_or("HTTP response has no header terminator")?;
    if header_end > MAX_HEADER_BYTES {
        return Err(format!(
            "HTTP headers are {header_end} bytes, over the {MAX_HEADER_BYTES}-byte cap"
        ));
    }
    let header_bytes = &raw[..header_end];
    let lines = split_lines(header_bytes);
    if lines.is_empty() {
        return Err("HTTP response is empty".to_string());
    }
    // Status line: HTTP/1.0|1.1 SP <code> SP <reason>.
    let status_line = std::str::from_utf8(lines[0])
        .map_err(|_| "HTTP status line is not valid UTF-8".to_string())?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if version != "HTTP/1.0" && version != "HTTP/1.1" {
        return Err(format!("HTTP status line has bad version {version:?}"));
    }
    let code_text = parts.next().ok_or("HTTP status line has no code")?;
    if code_text.len() != 3 || !code_text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("HTTP status code {code_text:?} is not 3 digits"));
    }
    let status: u16 = code_text.parse().unwrap();
    // Headers.
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in &lines[1..] {
        if line.is_empty() {
            continue;
        }
        let text =
            std::str::from_utf8(line).map_err(|_| "HTTP header is not valid UTF-8".to_string())?;
        let colon = text
            .find(':')
            .ok_or_else(|| format!("HTTP header line {text:?} has no ':'"))?;
        let name = text[..colon].trim().to_ascii_lowercase();
        if name.is_empty()
            || !name.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(
                        b,
                        b'!' | b'#'
                            | b'$'
                            | b'%'
                            | b'&'
                            | b'\''
                            | b'*'
                            | b'+'
                            | b'-'
                            | b'.'
                            | b'^'
                            | b'_'
                            | b'`'
                            | b'|'
                            | b'~'
                    )
            })
        {
            return Err(format!("HTTP header name {name:?} is not a token"));
        }
        headers.push((name, text[colon + 1..].trim().to_string()));
    }
    let body_raw = &raw[header_end..];
    // Transfer-Encoding wins over Content-Length (RFC 7230 §3.3.3).
    let chunked = headers.iter().any(|(n, v)| {
        n == "transfer-encoding"
            && v.to_ascii_lowercase()
                .split(',')
                .any(|t| t.trim() == "chunked")
    });
    let body = if chunked {
        decode_chunked(body_raw)?
    } else {
        match headers.iter().find(|(n, _)| n == "content-length") {
            Some((_, value)) => {
                let want: u64 = value
                    .parse()
                    .map_err(|_| format!("bad Content-Length {value:?}"))?;
                if want > MAX_BODY_BYTES {
                    return Err(format!(
                        "Content-Length {want} is over the {MAX_BODY_BYTES}-byte cap"
                    ));
                }
                // A second Content-Length with a different value is
                // a smuggling attempt, not a rounding error.
                for (n, v) in &headers {
                    if n == "content-length" && v != value {
                        return Err("conflicting Content-Length headers".to_string());
                    }
                }
                if (body_raw.len() as u64) < want {
                    return Err(format!(
                        "truncated body: Content-Length {want}, got {}",
                        body_raw.len()
                    ));
                }
                if (body_raw.len() as u64) > want {
                    return Err(format!(
                        "trailing data after Content-Length body ({} extra bytes)",
                        body_raw.len() as u64 - want
                    ));
                }
                body_raw.to_vec()
            }
            None => {
                if body_raw.len() as u64 > MAX_BODY_BYTES {
                    return Err(format!(
                        "body is {} bytes, over the {MAX_BODY_BYTES}-byte cap",
                        body_raw.len()
                    ));
                }
                body_raw.to_vec()
            }
        }
    };
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

/// Decode a chunked transfer body (RFC 7230 §4.1). Chunk sizes
/// are hex, may carry `;extensions`, and the stream ends with a
/// zero chunk plus optional trailers.
fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::new();
    let mut pos = 0;
    loop {
        // Chunk-size line, terminated by CRLF or LF.
        let line_end = find_line_end(raw, pos).ok_or("chunked body ends mid-size-line")?;
        let line = &raw[pos..line_end.0];
        let line_end_pos = line_end.1;
        let size_text = std::str::from_utf8(line)
            .map_err(|_| "chunk size line is not valid UTF-8".to_string())?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        if size_text.is_empty() || !size_text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("bad chunk size {size_text:?}"));
        }
        let size = u64::from_str_radix(size_text, 16)
            .map_err(|_| format!("chunk size {size_text:?} is too large"))?;
        pos = line_end_pos;
        if size == 0 {
            // Trailers until an empty line.
            loop {
                let (end, next) = find_line_end(raw, pos).ok_or("chunked body ends mid-trailer")?;
                if end == pos {
                    return Ok(out);
                }
                pos = next;
            }
        }
        let size = size as usize;
        if out.len() as u64 + size as u64 > MAX_BODY_BYTES {
            return Err(format!(
                "chunked body exceeds the {MAX_BODY_BYTES}-byte cap"
            ));
        }
        if raw.len() - pos < size {
            return Err("chunked body is truncated".to_string());
        }
        out.extend_from_slice(&raw[pos..pos + size]);
        pos += size;
        // Chunk data is followed by CRLF (or a bare LF).
        if raw.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        } else if raw.get(pos) == Some(&b'\n') {
            pos += 1;
        } else {
            return Err("chunk data is not followed by CRLF".to_string());
        }
    }
}

/// Find the end of the line starting at `pos`: returns (line end
/// excluding terminator, position after the terminator).
fn find_line_end(raw: &[u8], pos: usize) -> Option<(usize, usize)> {
    let mut i = pos;
    while i < raw.len() {
        if raw[i] == b'\n' {
            let mut end = i;
            if end > pos && raw[end - 1] == b'\r' {
                end -= 1;
            }
            return Some((end, i + 1));
        }
        i += 1;
    }
    None
}

/// Fetch one http:// URL natively, following redirects (max
/// `MAX_REDIRECTS`). A redirect to https:// is fetched via curl.
/// Returns the body of a 2xx response, or an error.
pub fn http_fetch(url_text: &str) -> Result<Vec<u8>, String> {
    let mut current = url_text.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let url = parse_url(&current)?;
        if url.scheme == Scheme::Https {
            return curl_fetch(&current);
        }
        if url.scheme != Scheme::Http {
            return Err(format!("http_fetch cannot fetch {current:?}"));
        }
        let raw = http_fetch_once(&url)?;
        let resp = parse_http_response(&raw)?;
        match resp.status {
            200..=299 => return Ok(resp.body),
            301 | 302 | 303 | 307 | 308 => {
                let loc = resp
                    .header("location")
                    .ok_or_else(|| format!("HTTP {} without a Location header", resp.status))?;
                if loc.is_empty() {
                    return Err(format!("HTTP {} with an empty Location", resp.status));
                }
                current = resolve_redirect(&current, loc)?;
            }
            s => {
                return Err(format!(
                    "HTTP {s} fetching {current} ({} bytes)",
                    resp.body.len()
                ));
            }
        }
    }
    Err(format!(
        "too many redirects fetching {url_text} (max {MAX_REDIRECTS})"
    ))
}

/// Resolve a `Location` value against the URL it came from:
/// absolute URL, absolute path, or path relative to the current
/// directory. A redirect must not change the URL's scheme to
/// anything other than http/https.
fn resolve_redirect(current: &str, location: &str) -> Result<String, String> {
    if location.starts_with("http://") || location.starts_with("https://") {
        let u = parse_url(location)?;
        if u.scheme == Scheme::File {
            return Err("redirect to a file:// URL is refused".to_string());
        }
        return Ok(location.to_string());
    }
    // Any other `scheme:` form (file:, ftp:, javascript:, …) is a
    // redirect off the repo, not a relative path — refuse it.
    if let Some(colon) = location.find(':') {
        let scheme = &location[..colon];
        if !scheme.is_empty()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            && scheme.bytes().next().unwrap().is_ascii_alphabetic()
        {
            return Err(format!("redirect to {scheme:?} is refused"));
        }
    }
    if location.starts_with("//") {
        // Scheme-relative: keep the current scheme.
        let scheme = current.split("://").next().unwrap_or("http");
        return Ok(format!("{scheme}:{location}"));
    }
    let base = parse_url(current)?;
    let scheme = match base.scheme {
        Scheme::Http => "http",
        Scheme::Https => "https",
        Scheme::File => return Err("cannot redirect from a file:// URL".to_string()),
    };
    let authority = if base.port == default_port(base.scheme) {
        base.host.clone()
    } else {
        format!("{}:{}", base.host, base.port)
    };
    let path = if let Some(p) = location.strip_prefix('/') {
        format!("/{p}")
    } else {
        // Relative to the current path's directory.
        let dir = match base.path.rfind('/') {
            Some(i) => &base.path[..=i],
            None => "/",
        };
        format!("{dir}{location}")
    };
    Ok(format!("{scheme}://{authority}{path}"))
}

/// One raw HTTP/1.1 GET over TCP, reading until the server closes
/// the connection (`Connection: close`). Timeouts bound a server
/// that never answers; the body cap bounds one that never stops.
fn http_fetch_once(url: &Url) -> Result<Vec<u8>, String> {
    use std::net::TcpStream;
    let host_for_dns = url.host.trim_matches(|c| c == '[' || c == ']');
    let addr = (host_for_dns, url.port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {}: {e}", url.host))?
        .next()
        .ok_or_else(|| format!("cannot resolve {}", url.host))?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(FETCH_TIMEOUT_SECS))
        .map_err(|e| format!("cannot connect to {}:{}: {e}", url.host, url.port))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(FETCH_TIMEOUT_SECS)))
        .ok();
    stream
        .set_write_timeout(Some(Duration::from_secs(FETCH_TIMEOUT_SECS)))
        .ok();
    let host_header = if url.port == default_port(Scheme::Http) {
        url.host.clone()
    } else {
        format!("{}:{}", url.host, url.port)
    };
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: dracpkg/0.1.0\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        url.path
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("writing HTTP request: {e}"))?;
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() as u64 > MAX_HEADER_BYTES as u64 + MAX_BODY_BYTES {
                    return Err(format!(
                        "HTTP response exceeds the {}-byte cap",
                        MAX_HEADER_BYTES as u64 + MAX_BODY_BYTES
                    ));
                }
            }
            Err(e) => {
                return Err(format!("reading HTTP response: {e}"));
            }
        }
    }
    if raw.is_empty() {
        return Err("empty HTTP response".to_string());
    }
    Ok(raw)
}

/// Fetch an https:// URL via `curl` (fixed argv, no shell, the
/// URL as a single argument). `--max-filesize` bounds the body
/// the same way the native client bounds its own.
pub fn curl_fetch(url: &str) -> Result<Vec<u8>, String> {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            &FETCH_TIMEOUT_SECS.to_string(),
            "--max-filesize",
            &MAX_BODY_BYTES.to_string(),
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stderr = stderr.trim();
        let shown: String = stderr.chars().take(300).collect();
        return Err(format!("curl failed fetching {url}: {shown}"));
    }
    Ok(out.stdout)
}

/// Fetch any supported URL (file://, http://, https://).
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let parsed = parse_url(url)?;
    match parsed.scheme {
        Scheme::File => {
            let data =
                fs::read(&parsed.path).map_err(|e| format!("cannot read {}: {e}", parsed.path))?;
            if data.len() as u64 > MAX_BODY_BYTES {
                return Err(format!(
                    "file {} is {} bytes, over the {MAX_BODY_BYTES}-byte cap",
                    parsed.path,
                    data.len()
                ));
            }
            Ok(data)
        }
        Scheme::Http => http_fetch(url),
        Scheme::Https => curl_fetch(url),
    }
}

/// Does a fetch error mean "no such file"? The three transports
/// report absence differently — file:// as an OS error, http:// as
/// a 404 status, curl as a 404 in its stderr — so the markers are
/// matched here, in one place, and nowhere else. Used only for
/// optional repo files (`groups.toml`): a repo without groups is
/// legitimate, a repo with a tampered groups file is not.
fn is_not_found_error(e: &str) -> bool {
    e.contains("No such file or directory")
        || e.contains("HTTP 404")
        || e.contains("returned error: 404")
}

/// Fetch a URL that may legitimately be absent: `Ok(None)` when
/// the server / filesystem says the file does not exist, `Ok(Some)`
/// on success, `Err` on any other failure (a transport error is
/// not absence, and must not silently drop a file the repo does
/// publish).
pub fn fetch_optional(url: &str) -> Result<Option<Vec<u8>>, String> {
    match fetch(url) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) => {
            if is_not_found_error(&e) {
                Ok(None)
            } else {
                Err(e)
            }
        }
    }
}

/// Join a repo-relative path (always `pool/…` or `index.json`)
/// onto a base URL without producing a double slash.
fn join_url(base: &str, rel: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), rel)
}

// ---------------------------------------------------------------------------
// Repo client
// ---------------------------------------------------------------------------

/// Client configuration: where the repo lives, which channel/arch,
/// which key to trust, and where cached state goes. Flags beat
/// environment variables beat defaults (see `ClientConfig::resolve`).
#[derive(Clone, Debug)]
pub struct ClientConfig {
    pub repo_base: String,
    pub channel: String,
    pub arch: Arch,
    pub pubkey: [u8; 32],
    pub state_dir: PathBuf,
}

impl ClientConfig {
    /// Resolve the configuration: explicit arguments first, then
    /// `$DRACPKG_REPO` / `$DRACPKG_CHANNEL` / `$DRACPKG_ARCH` /
    /// `$DRACPKG_PUBKEY` / `$DRACPKG_STATE`, then the defaults.
    /// `pubkey_path` is a path to a PEM SPKI public key file.
    pub fn resolve(
        repo_base: Option<String>,
        channel: Option<String>,
        arch: Option<String>,
        pubkey_path: Option<PathBuf>,
        state_dir: Option<PathBuf>,
    ) -> Result<ClientConfig, String> {
        Self::resolve_with_state_default(repo_base, channel, arch, pubkey_path, state_dir, None)
    }

    /// As `resolve`, but the state-dir fallback (used when neither
    /// an explicit dir nor `$DRACPKG_STATE` is set) can be
    /// overridden — the install commands pass
    /// `<install-root>/var/lib/dracpkg` here so a fake root keeps
    /// its state under itself.
    pub fn resolve_with_state_default(
        repo_base: Option<String>,
        channel: Option<String>,
        arch: Option<String>,
        pubkey_path: Option<PathBuf>,
        state_dir: Option<PathBuf>,
        state_dir_default: Option<PathBuf>,
    ) -> Result<ClientConfig, String> {
        let repo_base = repo_base
            .or_else(|| std::env::var("DRACPKG_REPO").ok())
            .unwrap_or_else(|| DEFAULT_REPO_BASE.to_string());
        if repo_base.trim().is_empty() {
            return Err("repo base URL is empty".to_string());
        }
        let channel = channel
            .or_else(|| std::env::var("DRACPKG_CHANNEL").ok())
            .unwrap_or_else(|| DEFAULT_CHANNEL.to_string());
        if channel.is_empty()
            || !channel
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!("bad channel {channel:?}"));
        }
        let arch_text = arch
            .or_else(|| std::env::var("DRACPKG_ARCH").ok())
            .unwrap_or_else(default_arch_text);
        let arch = Arch::parse(&arch_text).map_err(|e| format!("bad arch {arch_text:?}: {e}"))?;
        if arch == Arch::All {
            return Err("arch \"all\" is not a per-arch client arch".to_string());
        }
        let pubkey_path = pubkey_path
            .or_else(|| std::env::var("DRACPKG_PUBKEY").ok().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(DEFAULT_PUBKEY_PATH));
        let pubkey = package::load_pubkey(&pubkey_path)?;
        let state_dir = state_dir
            .or_else(|| std::env::var("DRACPKG_STATE").ok().map(PathBuf::from))
            .or(state_dir_default)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_DIR));
        Ok(ClientConfig {
            repo_base: repo_base.trim_end_matches('/').to_string(),
            channel,
            arch,
            pubkey,
            state_dir,
        })
    }
}

/// The build host's architecture, as a drac arch name. The guest
/// build overrides this with `--arch` (the crate is compiled for
/// the guest's arch there, so the default is still right).
pub fn default_arch_text() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64".to_string(),
        "x86" => "i686".to_string(),
        "aarch64" => "aarch64".to_string(),
        "arm" => "armv7".to_string(),
        other => other.to_string(),
    }
}

/// A repo client: a resolved config plus the cached index it works
/// from. The cached index is re-verified against the public key on
/// every load — the cache directory is untrusted storage.
pub struct RepoClient {
    pub config: ClientConfig,
}

impl RepoClient {
    pub fn new(config: ClientConfig) -> Self {
        RepoClient { config }
    }

    /// `<repo>/<channel>/<arch>/index.json`.
    pub fn index_url(&self) -> String {
        format!(
            "{}/{}/{}/index.json",
            self.config.repo_base,
            self.config.channel,
            self.config.arch.as_str()
        )
    }

    /// `<repo>/<channel>/<arch>/index.json.sig`.
    pub fn index_sig_url(&self) -> String {
        format!("{}.sig", self.index_url())
    }

    /// `<repo>/<channel>/<arch>/groups.toml`.
    pub fn groups_url(&self) -> String {
        format!(
            "{}/{}/{}/groups.toml",
            self.config.repo_base,
            self.config.channel,
            self.config.arch.as_str()
        )
    }

    /// `<repo>/<channel>/<arch>/groups.toml.sig`.
    pub fn groups_sig_url(&self) -> String {
        format!("{}.sig", self.groups_url())
    }

    /// Directory holding this channel/arch's cached index.
    pub fn cache_dir(&self) -> PathBuf {
        self.config.state_dir.join("indexes").join(format!(
            "{}-{}",
            self.config.channel,
            self.config.arch.as_str()
        ))
    }

    /// Directory holding downloaded packages.
    pub fn download_dir(&self) -> PathBuf {
        self.config.state_dir.join("cache")
    }

    pub fn cached_index_path(&self) -> PathBuf {
        self.cache_dir().join("index.json")
    }

    pub fn cached_sig_path(&self) -> PathBuf {
        self.cache_dir().join("index.json.sig")
    }

    pub fn cached_groups_path(&self) -> PathBuf {
        self.cache_dir().join("groups.toml")
    }

    pub fn cached_groups_sig_path(&self) -> PathBuf {
        self.cache_dir().join("groups.toml.sig")
    }

    /// Fetch the index + signature, verify the signature over the
    /// exact bytes, parse, and check the index is for this
    /// channel/arch — then, and only then, replace the cache.
    /// Any failure leaves the previous cache untouched.
    pub fn update(&self) -> Result<RepoIndex, String> {
        let index_bytes = fetch(&self.index_url())
            .map_err(|e| format!("fetching index {}: {e}", self.index_url()))?;
        if index_bytes.len() as u64 > repo::MAX_INDEX_BYTES {
            return Err(format!(
                "index is {} bytes, over the {}-byte cap",
                index_bytes.len(),
                repo::MAX_INDEX_BYTES
            ));
        }
        let sig_bytes =
            fetch(&self.index_sig_url()).map_err(|e| format!("fetching index signature: {e}"))?;
        if sig_bytes.len() != 64 {
            return Err(format!(
                "index signature is {} bytes, expected 64",
                sig_bytes.len()
            ));
        }
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&sig_bytes);
        if !ed25519::verify(&self.config.pubkey, &index_bytes, &sig) {
            return Err("index signature verification failed".to_string());
        }
        let text = std::str::from_utf8(&index_bytes)
            .map_err(|_| "index.json is not valid UTF-8".to_string())?;
        let index = repo::parse_index(text)?;
        if index.channel != self.config.channel {
            return Err(format!(
                "index channel is {:?}, expected {:?}",
                index.channel, self.config.channel
            ));
        }
        if index.arch != self.config.arch {
            return Err(format!(
                "index arch is {}, expected {}",
                index.arch.as_str(),
                self.config.arch.as_str()
            ));
        }
        // Only now, with a fully verified index, touch the cache.
        // Index first, then its signature: a crash between the two
        // leaves a mismatched pair, which `load_cached` rejects —
        // it fails closed, never half-accepts.
        let dir = self.cache_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create cache dir {dir:?}: {e}"))?;
        write_atomic(&self.cached_index_path(), &index_bytes)?;
        write_atomic(&self.cached_sig_path(), &sig_bytes)?;
        self.update_groups(&index)?;
        Ok(index)
    }

    /// Fetch the repo's `groups.toml` (if it publishes one) and
    /// cache it next to the index, signature-verified like the
    /// index and with every member checked against the index just
    /// fetched. A repo without a groups file is legitimate — any
    /// stale cached groups are removed, so a group cannot survive
    /// its repo dropping it. A present-but-unverifiable groups
    /// file fails the update closed, and the previous groups cache
    /// is left untouched (same posture as the index: a failed
    /// update never poisons the cache).
    fn update_groups(&self, index: &RepoIndex) -> Result<(), String> {
        match fetch_optional(&self.groups_url())
            .map_err(|e| format!("fetching groups {}: {e}", self.groups_url()))?
        {
            Some(groups_bytes) => {
                if groups_bytes.len() as u64 > groups::MAX_GROUPS_BYTES {
                    return Err(format!(
                        "groups file is {} bytes, over the {}-byte cap",
                        groups_bytes.len(),
                        groups::MAX_GROUPS_BYTES
                    ));
                }
                let sig_bytes = fetch(&self.groups_sig_url())
                    .map_err(|e| format!("fetching groups signature: {e}"))?;
                if sig_bytes.len() != 64 {
                    return Err(format!(
                        "groups signature is {} bytes, expected 64",
                        sig_bytes.len()
                    ));
                }
                let mut sig = [0u8; 64];
                sig.copy_from_slice(&sig_bytes);
                let parsed = groups::verify_groups_bytes(&groups_bytes, &sig, &self.config.pubkey)?;
                for g in &parsed {
                    for member in &g.packages {
                        if !index.packages.iter().any(|p| &p.name == member) {
                            return Err(format!(
                                "group {:?} lists {member:?}, which is not in the index",
                                g.name
                            ));
                        }
                    }
                }
                write_atomic(&self.cached_groups_path(), &groups_bytes)?;
                write_atomic(&self.cached_groups_sig_path(), &sig_bytes)?;
                Ok(())
            }
            None => {
                // No groups file on this repo: drop any stale cache.
                let _ = fs::remove_file(self.cached_groups_path());
                let _ = fs::remove_file(self.cached_groups_sig_path());
                Ok(())
            }
        }
    }

    /// Load the cached groups file, verifying its signature before
    /// trusting a byte of it. `Ok(None)` when the repo publishes
    /// no groups (nothing cached); a present-but-bad cache is an
    /// error, never a silent empty group set.
    pub fn load_cached_groups(&self) -> Result<Option<Vec<Group>>, String> {
        let path = self.cached_groups_path();
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read cached groups {path:?}: {e}")),
        };
        if bytes.len() as u64 > groups::MAX_GROUPS_BYTES {
            return Err(format!(
                "cached groups file is {} bytes, over the {}-byte cap",
                bytes.len(),
                groups::MAX_GROUPS_BYTES
            ));
        }
        let sig_path = self.cached_groups_sig_path();
        let sig_bytes = fs::read(&sig_path)
            .map_err(|e| format!("cannot read cached groups signature {sig_path:?}: {e}"))?;
        if sig_bytes.len() != 64 {
            return Err(format!(
                "cached groups signature is {} bytes, expected 64",
                sig_bytes.len()
            ));
        }
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&sig_bytes);
        Ok(Some(groups::verify_groups_bytes(
            &bytes,
            &sig,
            &self.config.pubkey,
        )?))
    }

    /// Load the cached index, verifying its signature and schema
    /// (and channel/arch) before trusting a byte of it.
    pub fn load_cached(&self) -> Result<RepoIndex, String> {
        let index_path = self.cached_index_path();
        let index_bytes = fs::read(&index_path).map_err(|e| {
            format!(
                "no cached index for {}/{} (run `dracpkg update` first): {e}",
                self.config.channel,
                self.config.arch.as_str()
            )
        })?;
        if index_bytes.len() as u64 > repo::MAX_INDEX_BYTES {
            return Err(format!(
                "cached index is {} bytes, over the {}-byte cap",
                index_bytes.len(),
                repo::MAX_INDEX_BYTES
            ));
        }
        let sig_path = self.cached_sig_path();
        let sig_bytes = fs::read(&sig_path)
            .map_err(|e| format!("cannot read cached index signature {sig_path:?}: {e}"))?;
        if sig_bytes.len() != 64 {
            return Err(format!(
                "cached index signature is {} bytes, expected 64",
                sig_bytes.len()
            ));
        }
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&sig_bytes);
        if !ed25519::verify(&self.config.pubkey, &index_bytes, &sig) {
            return Err(
                "cached index signature verification failed (cache is corrupt or tampered)"
                    .to_string(),
            );
        }
        let text = std::str::from_utf8(&index_bytes)
            .map_err(|_| "cached index.json is not valid UTF-8".to_string())?;
        let index = repo::parse_index(text)?;
        if index.channel != self.config.channel || index.arch != self.config.arch {
            return Err(format!(
                "cached index is for {}/{}, not {}/{}",
                index.channel,
                index.arch.as_str(),
                self.config.channel,
                self.config.arch.as_str()
            ));
        }
        Ok(index)
    }

    /// Packages whose name contains `term` (ASCII case-insensitive
    /// substring), in index order.
    pub fn search<'a>(&self, index: &'a RepoIndex, term: &str) -> Vec<&'a IndexPackage> {
        let needle = term.to_ascii_lowercase();
        index
            .packages
            .iter()
            .filter(|p| p.name.to_ascii_lowercase().contains(&needle))
            .collect()
    }

    /// Every version of `name` in the index, highest first.
    pub fn show<'a>(&self, index: &'a RepoIndex, name: &str) -> Vec<&'a IndexPackage> {
        let mut found: Vec<&IndexPackage> =
            index.packages.iter().filter(|p| p.name == name).collect();
        found.sort_by(|a, b| b.version.cmp(&a.version));
        found
    }

    /// Download a package: pick the highest version (or the exact
    /// `--version`), fetch it, check size + sha256 against the
    /// index, verify the package signature, and place it in the
    /// cache (or `--out`). Returns the final path.
    pub fn download(
        &self,
        index: &RepoIndex,
        name: &str,
        version: Option<Version>,
        out: Option<&Path>,
    ) -> Result<PathBuf, String> {
        Ok(self.download_verified(index, name, version, out)?.0)
    }

    /// Like [`Self::download`], but also returns the package
    /// verified in memory during the download — so a caller that
    /// needs the parsed package (the solver) does not re-read the
    /// file and verify it a second time. The bytes verified here
    /// are exactly the bytes written to `dest` (atomic write), and
    /// staging re-checks the payload digest from the staged tree,
    /// so no integrity check is lost. (M7: the solver used to
    /// download-verify and then `verify_package` the same
    /// 12,000-file package again — two ~7 s verifies on the host,
    /// minutes under the TCG guest — and the power-cut poll
    /// expired before the install ever reached staging.)
    pub fn download_verified(
        &self,
        index: &RepoIndex,
        name: &str,
        version: Option<Version>,
        out: Option<&Path>,
    ) -> Result<(PathBuf, package::VerifiedPackage), String> {
        let mut candidates: Vec<&IndexPackage> =
            index.packages.iter().filter(|p| p.name == name).collect();
        if candidates.is_empty() {
            return Err(format!("no package named {name:?} in the index"));
        }
        candidates.sort_by(|a, b| b.version.cmp(&a.version));
        let entry = match version {
            Some(v) => candidates
                .iter()
                .find(|p| p.version == v)
                .copied()
                .ok_or_else(|| format!("no package {name:?} version {v} in the index"))?,
            None => candidates[0],
        };
        let file_name = entry
            .file
            .rsplit('/')
            .next()
            .ok_or("index file entry has no file name")?;
        let url = join_url(
            &format!(
                "{}/{}/{}",
                self.config.repo_base,
                self.config.channel,
                self.config.arch.as_str()
            ),
            &entry.file,
        );
        let bytes = fetch(&url).map_err(|e| format!("fetching {url}: {e}"))?;
        if bytes.len() as u64 != entry.size {
            return Err(format!(
                "downloaded {} is {} bytes, index says {}",
                entry.file,
                bytes.len(),
                entry.size
            ));
        }
        let actual = sha256_hex(&bytes);
        if actual != entry.sha256 {
            return Err(format!(
                "downloaded {} sha256 {actual}, index says {}",
                entry.file, entry.sha256
            ));
        }
        // Verify the package signature in memory before the file
        // lands in the cache under its real name: `verify_package`
        // checks the filename against the manifest, so a temp file
        // with a different name would always fail — `verify_tar`
        // takes the expected name explicitly instead.
        let dir = self.download_dir();
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create cache dir {dir:?}: {e}"))?;
        let dest = match out {
            Some(p) => p.to_path_buf(),
            None => dir.join(file_name),
        };
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("cannot create {parent:?}: {e}"))?;
            }
        }
        let framing = package::detect_framing(&bytes)
            .map_err(|e| format!("downloaded package fails verification: {e}"))?;
        let tar_bytes = package::decompress_drac(&bytes)
            .map_err(|e| format!("downloaded package fails verification: {e}"))?;
        let verified = package::verify_tar(&tar_bytes, file_name, &self.config.pubkey, framing)
            .map_err(|e| format!("downloaded package fails verification: {e}"))?;
        if let Err(e) = write_atomic(&dest, &bytes) {
            return Err(format!("cannot place {dest:?}: {e}"));
        }
        Ok((dest, verified))
    }
}

/// Write a file atomically: temp file in the same directory, then
/// rename, so a crash mid-write never leaves a half-written index
/// or signature behind.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = parent.join(format!(".dracpkg-tmp-{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("cannot write {tmp:?}: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("cannot write {path:?}: {e}")
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ed25519;
    use crate::package::BuildInput;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn test_seed() -> [u8; 32] {
        let mut s = [0u8; 32];
        s[31] = 1;
        s
    }

    fn test_pubkey() -> [u8; 32] {
        ed25519::public_key(&test_seed())
    }

    // -- URL parsing -------------------------------------------------------

    #[test]
    fn url_parsing() {
        assert_eq!(
            parse_url("https://dracos-repo.vercel.app/stable/x86_64/index.json").unwrap(),
            Url {
                scheme: Scheme::Https,
                host: "dracos-repo.vercel.app".to_string(),
                port: 443,
                path: "/stable/x86_64/index.json".to_string(),
            }
        );
        assert_eq!(
            parse_url("http://127.0.0.1:8000/stable/").unwrap().port,
            8000
        );
        assert_eq!(parse_url("http://example.com").unwrap().path, "/");
        assert_eq!(parse_url("http://[::1]:8080/x").unwrap().host, "[::1]");
        assert_eq!(
            parse_url("file:///tmp/repo/stable").unwrap(),
            Url {
                scheme: Scheme::File,
                host: String::new(),
                port: 0,
                path: "/tmp/repo/stable".to_string(),
            }
        );
        assert_eq!(parse_url("file://repo/stable").unwrap().path, "repo/stable");
        for bad in [
            "ftp://example.com/x",
            "http://user@example.com/",
            "http://example.com:0/",
            "http://example.com:99999/",
            "http://example.com:notaport/",
            "http://",
            "http:///path",
            "https://example.com/x#frag",
            "http://exam ple.com/",
            "file://",
            "http://[::1/x",
        ] {
            assert!(parse_url(bad).is_err(), "accepted: {bad:?}");
        }
    }

    // -- HTTP response parsing ----------------------------------------------

    #[test]
    fn response_content_length() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\n\r\nhello";
        let r = parse_http_response(raw).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"hello");
        assert_eq!(r.header("content-type"), Some("text/plain"));
        // Truncated body.
        assert!(parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhel").is_err());
        // Trailing data.
        assert!(
            parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello!").is_err()
        );
        // Conflicting Content-Length.
        assert!(parse_http_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello!"
        )
        .is_err());
        // Same value twice is fine.
        assert!(parse_http_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello"
        )
        .is_ok());
        // Close-delimited (no Content-Length).
        let r = parse_http_response(b"HTTP/1.0 200 OK\r\n\r\nabc").unwrap();
        assert_eq!(r.body, b"abc");
        // Bad status line / no terminator.
        assert!(parse_http_response(b"HTTP/2 200 OK\r\n\r\nx").is_err());
        assert!(parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n").is_err());
        assert!(parse_http_response(b"GARBAGE").is_err());
    }

    #[test]
    fn response_chunked() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=x\r\n world\r\n0\r\nX-Trailer: y\r\n\r\n";
        let r = parse_http_response(raw).unwrap();
        assert_eq!(r.body, b"hello world");
        // Chunked wins over Content-Length.
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(raw).unwrap().body, b"abc");
        // Truncated chunk.
        assert!(parse_http_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel"
        )
        .is_err());
        // Bad chunk size.
        assert!(parse_http_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nabc\r\n0\r\n\r\n"
        )
        .is_err());
    }

    #[test]
    fn redirect_resolution() {
        assert_eq!(
            resolve_redirect("http://h/a/b/c", "/x/y").unwrap(),
            "http://h/x/y"
        );
        assert_eq!(
            resolve_redirect("http://h/a/b/c", "d").unwrap(),
            "http://h/a/b/d"
        );
        assert_eq!(
            resolve_redirect("http://h:8080/a", "https://o/p").unwrap(),
            "https://o/p"
        );
        assert_eq!(
            resolve_redirect("http://h/a", "//o/p").unwrap(),
            "http://o/p"
        );
        assert!(resolve_redirect("http://h/a", "file:///etc/passwd").is_err());
    }

    // -- Live HTTP server (in-test, localhost only) ------------------------

    /// A scripted HTTP server: each accepted connection gets the
    /// next response from the queue. Returns the base URL.
    fn scripted_server(responses: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let queue = Arc::new(Mutex::new(responses));
        let handle = std::thread::spawn(move || {
            for stream in listener.incoming().take(16) {
                let mut stream = match stream {
                    Ok(s) => s,
                    Err(_) => break,
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let next = queue.lock().unwrap().first().cloned();
                match next {
                    Some(resp) => {
                        // One queued response per request, in order.
                        queue.lock().unwrap().remove(0);
                        let _ = stream.write_all(&resp);
                    }
                    None => {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    }
                }
            }
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[test]
    fn http_fetch_live() {
        let body = b"hello world".to_vec();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes()
        .into_iter()
        .chain(body.iter().copied())
        .collect::<Vec<u8>>();
        let (base, _h) = scripted_server(vec![resp]);
        let got = http_fetch(&format!("{base}/x")).unwrap();
        assert_eq!(got, b"hello world");
    }

    #[test]
    fn http_fetch_redirect_and_chunked() {
        // First response redirects (relative path), second serves
        // chunked. The queue serves responses in order.
        let (base, _h) = scripted_server(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n"
                .to_vec(),
        ]);
        let got = http_fetch(&format!("{base}/start")).unwrap();
        assert_eq!(got, b"hello");
    }

    #[test]
    fn http_fetch_404_is_error() {
        let (base, _h) = scripted_server(vec![
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
        ]);
        assert!(http_fetch(&format!("{base}/nope")).is_err());
    }

    // -- End-to-end client against a file:// repo ---------------------------

    fn fixture_pkg_dir(tag: &str, name: &str, version: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dracpkg-m3-{tag}-{name}-{version}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("usr/share")).unwrap();
        fs::write(
            dir.join("manifest.toml"),
            format!(
                "name = \"{name}\"\nversion = \"{version}\"\narch = \"x86_64\"\ndescription = \"M3 fixture\"\nlicense = \"GPL-3.0-or-later\"\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("usr/share/data.txt"),
            format!("{name} {version}\n"),
        )
        .unwrap();
        dir
    }

    /// Build a file:// repo tree with two packages + a signed
    /// index, and a client pointed at it. Returns (client, repo
    /// root, state dir). Caller cleans up. `tag` makes the temp
    /// dirs unique per test — the tests run in parallel and must
    /// not share (or delete) each other's trees.
    fn fixture_repo(tag: &str) -> (RepoClient, PathBuf, PathBuf) {
        assert!(
            Command::new("zstd").arg("--version").output().is_ok(),
            "SKIP: zstd CLI is not installed on this host (VPS is the arbiter)"
        );
        let root = std::env::temp_dir().join(format!("dracpkg-m3-repo-{tag}"));
        let _ = fs::remove_dir_all(&root);
        let arch_dir = root.join("stable").join("x86_64");
        let pool = arch_dir.join("pool");
        fs::create_dir_all(&pool).unwrap();
        for (name, version) in [("alpha", "0.1.0"), ("alpha", "0.2.0"), ("beta", "0.2.0")] {
            let dir = fixture_pkg_dir(tag, name, version);
            let bytes = package::build_package(&BuildInput {
                src_dir: dir.clone(),
                seed: test_seed(),
                zstd_level: 3,
            })
            .unwrap();
            fs::write(pool.join(format!("{name}_{version}_x86_64.drac")), &bytes).unwrap();
            let _ = fs::remove_dir_all(&dir);
        }
        let (index_bytes, sig) =
            repo::build_index(&arch_dir, "stable", "2026-11-26", &test_seed()).unwrap();
        fs::write(arch_dir.join("index.json"), &index_bytes).unwrap();
        fs::write(arch_dir.join("index.json.sig"), sig).unwrap();
        let state = std::env::temp_dir().join(format!("dracpkg-m3-state-{tag}"));
        let _ = fs::remove_dir_all(&state);
        let client = RepoClient::new(ClientConfig {
            repo_base: format!("file://{}", root.display()),
            channel: "stable".to_string(),
            arch: Arch::X86_64,
            pubkey: test_pubkey(),
            state_dir: state.clone(),
        });
        (client, root, state)
    }

    #[test]
    fn client_update_search_show_download() {
        if Command::new("zstd").arg("--version").output().is_err() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (client, root, state) = fixture_repo("e2e");
        // No cache yet: search fails closed with a clear message.
        assert!(client.load_cached().is_err());
        let index = client.update().unwrap();
        assert_eq!(index.packages.len(), 3);
        // Cache files landed.
        assert!(client.cached_index_path().exists());
        assert!(client.cached_sig_path().exists());
        // Re-load from cache: same content.
        let cached = client.load_cached().unwrap();
        assert_eq!(cached, index);
        // Search is a case-insensitive substring on the name.
        assert_eq!(client.search(&cached, "ALP").len(), 2);
        assert_eq!(client.search(&cached, "beta").len(), 1);
        assert!(client.search(&cached, "zzz").is_empty());
        // Show: highest version first.
        let shown = client.show(&cached, "alpha");
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].version.to_string(), "0.2.0");
        assert_eq!(shown[1].version.to_string(), "0.1.0");
        assert!(client.show(&cached, "nope").is_empty());
        // Download: highest version by default.
        let path = client.download(&cached, "alpha", None, None).unwrap();
        assert_eq!(path, client.download_dir().join("alpha_0.2.0_x86_64.drac"));
        assert!(path.exists());
        // Exact version.
        let path = client
            .download(
                &cached,
                "alpha",
                Some(Version::parse("0.1.0").unwrap()),
                None,
            )
            .unwrap();
        assert!(path.ends_with("alpha_0.1.0_x86_64.drac"));
        // Unknown package / version fail.
        assert!(client.download(&cached, "nope", None, None).is_err());
        assert!(client
            .download(
                &cached,
                "alpha",
                Some(Version::parse("9.9.9").unwrap()),
                None
            )
            .is_err());
        // download_verified returns the same path plus the
        // package verified in memory (M7: the solver uses this
        // so it does not verify the same bytes twice).
        let (vpath, verified) = client
            .download_verified(&cached, "alpha", None, None)
            .unwrap();
        assert_eq!(vpath, client.download_dir().join("alpha_0.2.0_x86_64.drac"));
        assert_eq!(verified.manifest.name, "alpha");
        assert_eq!(verified.manifest.version.to_string(), "0.2.0");
        assert!(!verified.entries.is_empty());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&state);
    }

    #[test]
    fn client_update_rejects_bad_signature_and_keeps_cache() {
        if Command::new("zstd").arg("--version").output().is_err() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (client, root, state) = fixture_repo("badsig");
        assert_eq!(client.update().unwrap().packages.len(), 3);
        let good_index = fs::read(client.cached_index_path()).unwrap();
        // Tamper the repo's index signature: update must fail and
        // the good cache must stay in place.
        let sig_path = root.join("stable").join("x86_64").join("index.json.sig");
        let mut sig = fs::read(&sig_path).unwrap();
        sig[0] ^= 1;
        fs::write(&sig_path, &sig).unwrap();
        assert!(client.update().is_err());
        assert_eq!(fs::read(client.cached_index_path()).unwrap(), good_index);
        // Tamper the cached index instead: load must fail closed.
        let mut bad = good_index.clone();
        bad[10] ^= 1;
        fs::write(client.cached_index_path(), &bad).unwrap();
        assert!(client.load_cached().is_err());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&state);
    }

    #[test]
    fn client_download_rejects_tampered_pool() {
        if Command::new("zstd").arg("--version").output().is_err() {
            eprintln!("SKIP: zstd CLI is not installed on this host (VPS is the arbiter)");
            return;
        }
        let (client, root, state) = fixture_repo("tamper");
        let index = client.update().unwrap();
        // Flip a byte in the pool file: the index hash no longer
        // matches, so download must fail and leave nothing behind.
        let pool_file = root
            .join("stable")
            .join("x86_64")
            .join("pool")
            .join("beta_0.2.0_x86_64.drac");
        let mut bytes = fs::read(&pool_file).unwrap();
        bytes[12] ^= 1;
        fs::write(&pool_file, &bytes).unwrap();
        assert!(client.download(&index, "beta", None, None).is_err());
        assert!(!client
            .download_dir()
            .join("beta_0.2.0_x86_64.drac")
            .exists());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&state);
    }

    #[test]
    fn config_resolution() {
        // Env vars are the fallback; explicit args win.
        std::env::set_var("DRACPKG_REPO", "file:///tmp/r");
        std::env::set_var("DRACPKG_CHANNEL", "testing");
        std::env::set_var("DRACPKG_ARCH", "aarch64");
        std::env::set_var("DRACPKG_STATE", "/tmp/dracpkg-test-state");
        // A pubkey file is needed: write the test pubkey as SPKI PEM
        // via the keyfile round-trip (the test key is derived from
        // the seed; re-derive the PEM from the existing repo pubkey
        // is overkill — use the repo tree's real pubkey file).
        let pubkey_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../repo/dracos-repo-signing.pub");
        if pubkey_path.exists() {
            let cfg = ClientConfig::resolve(
                Some("https://example.invalid/stable".to_string()),
                None,
                None,
                Some(pubkey_path),
                None,
            )
            .unwrap();
            assert_eq!(cfg.repo_base, "https://example.invalid/stable");
            assert_eq!(cfg.channel, "testing");
            assert_eq!(cfg.arch, Arch::Aarch64);
            assert_eq!(cfg.state_dir, PathBuf::from("/tmp/dracpkg-test-state"));
            assert!(
                ClientConfig::resolve(None, Some("BAD CHANNEL".into()), None, None, None).is_err()
            );
            assert!(ClientConfig::resolve(None, None, Some("mips".into()), None, None).is_err());
        }
        std::env::remove_var("DRACPKG_REPO");
        std::env::remove_var("DRACPKG_CHANNEL");
        std::env::remove_var("DRACPKG_ARCH");
        std::env::remove_var("DRACPKG_STATE");
    }
}
