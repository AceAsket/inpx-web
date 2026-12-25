use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::{Compression, write::GzEncoder};
use hyper::body::{Body as _, Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use serde::Deserialize;

use crate::http::{Body, body};

pub const PROBE: HeaderName = HeaderName::from_static("x-inpx-managed-asset");
const FILE_LIMIT: usize = 8 * 1024 * 1024;
const TOTAL_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub(crate) directory: PathBuf,
    pub(crate) prefix: String,
    pub(crate) app_directory: String,
    pub(crate) metrics_path: String,
    pub(crate) opds_path: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    files: Vec<String>,
}

pub struct Assets {
    files: HashMap<String, Asset>,
}

struct Asset {
    bytes: Bytes,
    gzip: Option<Bytes>,
    gzip_etag: Option<HeaderValue>,
    headers: HeaderMap,
    modified: SystemTime,
}

pub struct Delivery<'a> {
    asset: &'a Asset,
    status: StatusCode,
    range: Option<Range<usize>>,
    gzip: bool,
    head: bool,
    pub needs_probe: bool,
}

impl Assets {
    pub(crate) fn has_path(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    pub fn load(config: Option<Config>) -> Self {
        let files = config.and_then(Self::read).unwrap_or_default();
        Self { files }
    }

    fn read(config: Config) -> Option<HashMap<String, Asset>> {
        let Config {
            directory,
            prefix,
            app_directory,
            metrics_path,
            opds_path,
        } = config;
        // Express route patterns could take precedence over a bundled asset.
        if !metrics_path.bytes().all(url_byte)
            || !prefix.bytes().all(url_byte)
            || opds_path
                .as_ref()
                .is_some_and(|path| !path.bytes().all(url_byte))
        {
            return None;
        }
        let metrics_path = metrics_path.trim_end_matches('/');
        let opds_path = opds_path
            .as_deref()
            .map(|path| path.trim_end_matches('/').to_ascii_lowercase());
        let is_reserved = |path: &str| {
            let path = path.trim_end_matches('/');
            [metrics_path, "/health", "/ready", "/api/index-status"]
                .iter()
                .any(|reserved| path.eq_ignore_ascii_case(reserved))
                || opds_path.as_ref().is_some_and(|prefix| {
                    path.to_ascii_lowercase()
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
        };
        let prefix = prefix.trim_end_matches('/');
        let root = directory.canonicalize().ok()?;
        let marker = root.join(".inpx-web-managed.json");
        if !marker.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let mut manifest: Manifest =
            serde_json::from_reader(File::open(marker).ok()?.take(1024 * 1024)).ok()?;
        manifest.files.push("version.txt".to_owned());
        let mut remaining = TOTAL_LIMIT;
        let mut files = HashMap::new();
        for name in manifest.files {
            if !is_app_asset(&name, &app_directory) {
                continue;
            }
            let path = format!("{prefix}/{name}");
            if is_reserved(&path) || files.contains_key(&path) {
                continue;
            }
            if let Some(asset) =
                Asset::read(&root, &name, !prefix.is_empty(), remaining.min(FILE_LIMIT))
            {
                let stored = asset.bytes.len() + asset.gzip.as_ref().map_or(0, Bytes::len);
                remaining = remaining.saturating_sub(stored);
                files.insert(path, asset);
            }
        }
        let home = format!("{prefix}/");
        if !is_reserved(&home)
            && let Some(index) = files.get(&format!("{prefix}/index.html"))
        {
            files.insert(
                home,
                Asset {
                    bytes: index.bytes.clone(),
                    gzip: index.gzip.clone(),
                    gzip_etag: index.gzip_etag.clone(),
                    headers: index.headers.clone(),
                    modified: index.modified,
                },
            );
        }
        Some(files)
    }

    pub fn select(&self, request: &Request<Incoming>, gate: bool) -> Option<Delivery<'_>> {
        if !request.body().is_end_stream() {
            return None;
        }
        self.select_parts(
            request.method(),
            request.uri().path(),
            request.headers(),
            gate,
        )
    }

    fn select_parts(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
        gate: bool,
    ) -> Option<Delivery<'_>> {
        if !matches!(*method, Method::GET | Method::HEAD) {
            return None;
        }
        let asset = self.files.get(path)?;
        if [
            header::UPGRADE,
            header::IF_MATCH,
            header::IF_UNMODIFIED_SINCE,
            header::EXPECT,
        ]
        .iter()
        .any(|key| headers.contains_key(key))
        {
            return None;
        }
        if headers
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .nth(1)
            .is_some()
        {
            return None;
        }
        let has_range = headers.contains_key(header::RANGE);
        let use_gzip = !has_range && asset.gzip.is_some() && accepts_gzip(headers);
        let (status, range) = if asset.is_fresh(headers, use_gzip) {
            (StatusCode::NOT_MODIFIED, None)
        } else if let Some(value) = single_header(headers, header::RANGE)? {
            // Delegate less common range requests to the existing static handler.
            if headers.contains_key(header::IF_RANGE) {
                return None;
            }
            (
                StatusCode::PARTIAL_CONTENT,
                Some(byte_range(value, asset.bytes.len())?),
            )
        } else {
            (StatusCode::OK, None)
        };
        let needs_probe = gate
            || path.ends_with('/')
            || headers.contains_key(header::COOKIE)
            || headers.contains_key("x-forwarded-proto")
            || headers
                .get_all(header::ACCEPT)
                .iter()
                .any(|value| value.as_bytes().windows(9).any(|part| part == b"text/html"));
        Some(Delivery {
            asset,
            status,
            range,
            gzip: use_gzip,
            head: *method == Method::HEAD,
            needs_probe,
        })
    }
}

fn url_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'-' | b'_')
}

fn is_app_asset(name: &str, app_directory: &str) -> bool {
    if !name.bytes().all(url_byte)
        || name
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.') || part.ends_with('.'))
    {
        return false;
    }
    match name.split_once('/') {
        Some((folder, _)) => folder == app_directory,
        None => matches!(
            name,
            "index.html"
                | "version.txt"
                | "build-id.txt"
                | "sw.js"
                | "favicon.ico"
                | "robots.txt"
                | "manifest.webmanifest"
                | "reader.webmanifest"
                | "pwa-icon-192.png"
                | "pwa-icon-512.png"
                | "pwa-icon.svg"
                | "reader-icon-192.png"
                | "reader-icon-512.png"
                | "reader-icon.svg"
                | "reader-favicon.ico"
                | "shelves-icon.svg"
                | "inpx-reader-download-qr.svg"
        ),
    }
}

impl Asset {
    fn read(root: &Path, name: &str, prefixed: bool, limit: usize) -> Option<Self> {
        let (mime, rewritable) = content_type(name)?;
        let path = root.join(name).canonicalize().ok()?;
        if !path.starts_with(root)
            || (prefixed && rewritable && !root.join(format!("{name}.replaced")).is_file())
        {
            return None;
        }
        let file = File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        let length = usize::try_from(metadata.len()).ok()?;
        if !metadata.is_file() || length > limit {
            return None;
        }
        let elapsed = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        // fs.Stats.mtime rounds fractional milliseconds before creating the Date.
        let millis = (elapsed.as_secs() as f64 * 1000.0
            + f64::from(elapsed.subsec_nanos()) / 1_000_000.0)
            .round() as u64;
        if millis / 1000 >= 253_402_300_800 {
            return None; // An HTTP date has a four-digit year.
        }
        let modified = UNIX_EPOCH + Duration::from_secs(millis / 1000);
        let mut bytes = Vec::with_capacity(length);
        file.take(length as u64 + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() != length {
            return None;
        }
        let compressible = is_compressible(name);
        let gzip = compressible.then(|| gzip_bytes(&bytes)).flatten();
        let gzip_etag = match &gzip {
            Some(_) => {
                Some(HeaderValue::from_str(&format!("W/\"{length:x}-{millis:x}-gz\"")).ok()?)
            }
            None => None,
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(cache_control(name)),
        );
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        headers.insert(
            header::ETAG,
            HeaderValue::from_str(&format!("W/\"{length:x}-{millis:x}\"")).ok()?,
        );
        headers.insert(
            header::LAST_MODIFIED,
            HeaderValue::from_str(&httpdate::fmt_http_date(modified)).ok()?,
        );
        headers.insert(
            "x-robots-tag",
            HeaderValue::from_static("noindex, nofollow"),
        );
        if compressible {
            headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        Some(Self {
            bytes: Bytes::from(bytes),
            gzip,
            gzip_etag,
            headers,
            modified,
        })
    }

    fn is_fresh(&self, headers: &HeaderMap, use_gzip: bool) -> bool {
        let has_no_cache = headers
            .get_all(header::CACHE_CONTROL)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|token| token.trim() == "no-cache");
        let active_etag = if use_gzip {
            self.gzip_etag
                .as_ref()
                .unwrap_or(&self.headers[header::ETAG])
        } else {
            &self.headers[header::ETAG]
        };
        let matches_etag = |value: &str| {
            let tag = active_etag.to_str().expect("ASCII ETag");
            value == "*"
                || value
                    .split(',')
                    .map(str::trim)
                    .any(|candidate| candidate.strip_prefix("W/").unwrap_or(candidate) == &tag[2..])
        };
        let tag = headers
            .get(header::IF_NONE_MATCH)
            .filter(|value| !value.is_empty());
        let date = headers
            .get(header::IF_MODIFIED_SINCE)
            .filter(|value| !value.is_empty());
        !has_no_cache
            && (tag.is_some() || date.is_some())
            && tag.is_none_or(|value| value.to_str().is_ok_and(matches_etag))
            && date.is_none_or(|value| {
                value
                    .to_str()
                    .ok()
                    .and_then(|date| httpdate::parse_http_date(date).ok())
                    .is_some_and(|time| time >= self.modified)
            })
    }
}

impl Delivery<'_> {
    pub fn response(self, security: Option<&HeaderMap>) -> Response<Body> {
        let mut headers = self.asset.headers.clone();
        if let Some(security) = security {
            for name in [
                header::SET_COOKIE,
                header::STRICT_TRANSPORT_SECURITY,
                header::CONTENT_SECURITY_POLICY,
            ] {
                for value in security.get_all(&name) {
                    headers.append(&name, value.clone());
                }
            }
        }
        if self.gzip
            && let Some(etag) = &self.asset.gzip_etag
        {
            headers.insert(header::ETAG, etag.clone());
        }
        let bytes = if self.status == StatusCode::NOT_MODIFIED {
            headers.remove(header::CONTENT_TYPE);
            Bytes::new()
        } else if self.gzip {
            let gz = self.asset.gzip.as_ref().expect("gzip asset bytes");
            headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            headers.remove(header::ACCEPT_RANGES);
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(gz.len()));
            if self.head { Bytes::new() } else { gz.clone() }
        } else {
            let bytes = if let Some(range) = self.range {
                headers.insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!(
                        "bytes {}-{}/{}",
                        range.start,
                        range.end - 1,
                        self.asset.bytes.len()
                    ))
                    .expect("valid byte range"),
                );
                self.asset.bytes.slice(range)
            } else {
                self.asset.bytes.clone()
            };
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len()));
            if self.head { Bytes::new() } else { bytes }
        };
        let mut response = Response::new(body(bytes));
        *response.status_mut() = self.status;
        *response.headers_mut() = headers;
        response
    }
}

pub(crate) fn accepts_gzip(headers: &HeaderMap) -> bool {
    let mut explicit_q: Option<f32> = None;
    let mut wildcard_q: Option<f32> = None;
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for item in text.split(',') {
            let mut parts = item.split(';');
            let coding = parts.next().unwrap_or_default().trim();
            if coding.is_empty() {
                continue;
            }
            let mut q = 1.0_f32;
            let mut valid = true;
            for param in parts {
                let param = param.trim();
                if param.is_empty() {
                    continue;
                }
                let Some((key, val)) = param.split_once('=') else {
                    valid = false;
                    break;
                };
                if key.trim().eq_ignore_ascii_case("q") {
                    match parse_qvalue(val.trim()) {
                        Some(parsed) => q = parsed,
                        None => {
                            valid = false;
                            break;
                        }
                    }
                }
            }
            if !valid {
                continue;
            }
            if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
                explicit_q = Some(explicit_q.map_or(q, |prev| prev.min(q)));
            } else if coding == "*" {
                wildcard_q = Some(wildcard_q.map_or(q, |prev| prev.min(q)));
            }
        }
    }
    explicit_q.or(wildcard_q).is_some_and(|q| q > 0.0)
}

fn parse_qvalue(text: &str) -> Option<f32> {
    if text.is_empty()
        || !text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    let q: f32 = text.parse().ok()?;
    (q.is_finite() && (0.0..=1.0).contains(&q)).then_some(q)
}

fn is_compressible(name: &str) -> bool {
    matches!(
        name.rsplit('.').next(),
        Some("js" | "css" | "html" | "svg" | "json" | "webmanifest" | "txt" | "wasm")
    )
}

fn gzip_bytes(raw: &[u8]) -> Option<Bytes> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(raw).ok()?;
    let compressed = encoder.finish().ok()?;
    (compressed.len() < raw.len()).then(|| Bytes::from(compressed))
}

fn single_header(headers: &HeaderMap, name: HeaderName) -> Option<Option<&str>> {
    let mut values = headers.get_all(name).into_iter();
    let value = values.next().map(HeaderValue::to_str).transpose().ok()?;
    (values.next().is_none()).then_some(value)
}

fn byte_range(value: &str, length: usize) -> Option<Range<usize>> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let number = |part: &str| {
        (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| part.parse::<usize>().ok())
            .flatten()
    };
    if start.is_empty() {
        let count = number(end)?;
        return (count != 0 && length != 0).then(|| length.saturating_sub(count)..length);
    }
    let start = number(start)?;
    let end = if end.is_empty() {
        length
    } else {
        number(end)?.saturating_add(1).min(length)
    };
    (start < end).then_some(start..end)
}

fn cache_control(name: &str) -> &'static str {
    let file = name.rsplit('/').next().unwrap_or(name);
    match file {
        "index.html" => "no-cache, must-revalidate",
        "sw.js"
        | "manifest.webmanifest"
        | "reader.webmanifest"
        | "build-id.txt"
        | "version.txt" => "no-store",
        _ => {
            let mut parts = file.rsplit('.');
            let immutable = matches!(parts.next(), Some("js" | "css"))
                && parts.next().is_some_and(|hash| {
                    hash.len() >= 8 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                && parts.next().is_some();
            if immutable {
                "public, max-age=2592000, immutable"
            } else {
                "public, max-age=0"
            }
        }
    }
}

fn content_type(name: &str) -> Option<(&'static str, bool)> {
    Some(match name.rsplit('.').next()? {
        "html" => ("text/html; charset=UTF-8", true),
        "js" => ("application/javascript; charset=UTF-8", true),
        "css" => ("text/css; charset=UTF-8", true),
        "txt" => ("text/plain; charset=UTF-8", false),
        "json" | "map" => ("application/json; charset=UTF-8", false),
        "webmanifest" => ("application/manifest+json", false),
        "ico" => ("image/x-icon", false),
        "svg" => ("image/svg+xml", false),
        "png" => ("image/png", false),
        "webp" => ("image/webp", false),
        "jpg" | "jpeg" => ("image/jpeg", false),
        "woff" => ("font/woff", false),
        "woff2" => ("font/woff2", false),
        "ttf" => ("font/ttf", false),
        "wasm" => ("application/wasm", false),
        "bcmap" | "pfb" => ("application/octet-stream", false),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Read;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use flate2::read::GzDecoder;
    use http_body_util::BodyExt;
    use hyper::Method;
    use hyper::StatusCode;
    use hyper::header::{self, HeaderMap, HeaderValue};

    use super::{Assets, Config, accepts_gzip};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "inpx-assets-test-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn headers_with(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(
                header::HeaderName::from_bytes(name.as_bytes()).expect("header name"),
                HeaderValue::from_str(value).expect("header value"),
            );
        }
        map
    }

    #[test]
    fn accepts_gzip_respects_q_values() {
        assert!(!accepts_gzip(&HeaderMap::new()));
        assert!(accepts_gzip(&headers_with(&[("accept-encoding", "gzip")])));
        assert!(accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "deflate, br, GZIP"
        )])));
        assert!(accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "x-gzip"
        )])));
        assert!(accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "br, gzip;q=0.5"
        )])));
        assert!(accepts_gzip(&headers_with(&[("accept-encoding", "*")])));
        assert!(!accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "gzip;q=0"
        )])));
        assert!(!accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "gzip; q=0.000"
        )])));
        assert!(!accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "*, gzip;q=0"
        )])));
        assert!(!accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "*;q=0"
        )])));
        assert!(!accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "br, deflate"
        )])));
        assert!(!accepts_gzip(&headers_with(&[(
            "accept-encoding",
            "gzip;q=invalid"
        )])));
        assert!(accepts_gzip(&headers_with(&[
            ("accept-encoding", "deflate"),
            ("accept-encoding", "gzip"),
        ])));
    }

    #[tokio::test]
    async fn precompressed_assets_serve_gzip_vary_etag_and_range() {
        let dir = TempDir::new("gzip");
        let app_dir = dir.0.join("app");
        fs::create_dir_all(&app_dir).expect("app dir");
        let js_raw = "// repeated static asset payload\n".repeat(400);
        let html_raw = "<!doctype html><html><body>".to_owned()
            + &"hello world ".repeat(100)
            + "</body></html>";
        let tiny_raw = b"ok";
        let png_raw = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
        fs::write(app_dir.join("bundle.1234abcd.js"), &js_raw).expect("write js");
        fs::write(dir.0.join("index.html"), &html_raw).expect("write html");
        fs::write(dir.0.join("version.txt"), tiny_raw).expect("write version");
        fs::write(dir.0.join("pwa-icon-192.png"), &png_raw).expect("write png");
        fs::write(
            dir.0.join(".inpx-web-managed.json"),
            r#"{"files":["app/bundle.1234abcd.js","index.html","pwa-icon-192.png"]}"#,
        )
        .expect("write manifest");

        let assets = Assets::load(Some(Config {
            directory: dir.0.clone(),
            prefix: String::new(),
            app_directory: "app".into(),
            metrics_path: "/metrics".into(),
            opds_path: Some("/opds".into()),
        }));

        // Raw response on compressible JS emits Vary: Accept-Encoding and uncompressed bytes.
        let raw_resp = assets
            .select_parts(
                &Method::GET,
                "/app/bundle.1234abcd.js",
                &HeaderMap::new(),
                false,
            )
            .expect("raw delivery")
            .response(None);
        assert_eq!(raw_resp.status(), StatusCode::OK);
        assert!(raw_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(raw_resp.headers()[header::VARY], "Accept-Encoding");
        let raw_etag = raw_resp.headers()[header::ETAG]
            .to_str()
            .unwrap()
            .to_owned();
        let raw_body = raw_resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(raw_body.as_ref(), js_raw.as_bytes());

        // Gzip response has Content-Encoding: gzip, -gz ETag, Vary, smaller body that decodes to raw.
        let gz_headers = headers_with(&[("accept-encoding", "br, gzip")]);
        let gz_resp = assets
            .select_parts(&Method::GET, "/app/bundle.1234abcd.js", &gz_headers, false)
            .expect("gzip delivery")
            .response(None);
        assert_eq!(gz_resp.status(), StatusCode::OK);
        assert_eq!(gz_resp.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(gz_resp.headers()[header::VARY], "Accept-Encoding");
        let gz_etag = gz_resp.headers()[header::ETAG].to_str().unwrap().to_owned();
        assert_eq!(gz_etag, format!("{}-gz\"", raw_etag.trim_end_matches('"')));
        let gz_len: usize = gz_resp.headers()[header::CONTENT_LENGTH]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let gz_body = gz_resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(gz_body.len(), gz_len);
        assert!(gz_body.len() < js_raw.len());
        let mut decoded = Vec::new();
        GzDecoder::new(gz_body.as_ref())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, js_raw.as_bytes());

        // HEAD with Accept-Encoding: gzip reports compressed Content-Length and empty body.
        let head_resp = assets
            .select_parts(&Method::HEAD, "/app/bundle.1234abcd.js", &gz_headers, false)
            .expect("head gzip delivery")
            .response(None);
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert_eq!(head_resp.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(head_resp.headers()[header::ETAG], gz_etag.as_str());
        assert_eq!(
            head_resp.headers()[header::CONTENT_LENGTH],
            gz_len.to_string().as_str()
        );
        assert!(
            head_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .is_empty()
        );

        // If-None-Match with -gz ETag returns 304; mismatched raw ETag returns 200 gzip.
        let inm_gz = headers_with(&[("accept-encoding", "gzip"), ("if-none-match", &gz_etag)]);
        let not_mod = assets
            .select_parts(&Method::GET, "/app/bundle.1234abcd.js", &inm_gz, false)
            .expect("304 delivery")
            .response(None);
        assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(not_mod.headers()[header::ETAG], gz_etag.as_str());
        assert_eq!(not_mod.headers()[header::VARY], "Accept-Encoding");

        let inm_raw_with_gz =
            headers_with(&[("accept-encoding", "gzip"), ("if-none-match", &raw_etag)]);
        let mismatch = assets
            .select_parts(
                &Method::GET,
                "/app/bundle.1234abcd.js",
                &inm_raw_with_gz,
                false,
            )
            .expect("mismatch delivery")
            .response(None);
        assert_eq!(mismatch.status(), StatusCode::OK);
        assert_eq!(mismatch.headers()[header::CONTENT_ENCODING], "gzip");

        // gzip;q=0 falls back to raw with raw ETag and Vary.
        let q0_resp = assets
            .select_parts(
                &Method::GET,
                "/app/bundle.1234abcd.js",
                &headers_with(&[("accept-encoding", "gzip;q=0")]),
                false,
            )
            .expect("q0 delivery")
            .response(None);
        assert_eq!(q0_resp.status(), StatusCode::OK);
        assert!(q0_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(q0_resp.headers()[header::ETAG], raw_etag.as_str());
        assert_eq!(q0_resp.headers()[header::VARY], "Accept-Encoding");

        // Range request bypasses gzip even when Accept-Encoding: gzip is present.
        let range_resp = assets
            .select_parts(
                &Method::GET,
                "/app/bundle.1234abcd.js",
                &headers_with(&[("accept-encoding", "gzip"), ("range", "bytes=0-9")]),
                false,
            )
            .expect("range delivery")
            .response(None);
        assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
        assert!(range_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(
            range_resp
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            &js_raw.as_bytes()[..10]
        );

        // Home "/" inherits gzip from index.html.
        let home_resp = assets
            .select_parts(&Method::GET, "/", &gz_headers, false)
            .expect("home delivery")
            .response(None);
        assert_eq!(home_resp.status(), StatusCode::OK);
        assert_eq!(home_resp.headers()[header::CONTENT_ENCODING], "gzip");

        // Tiny text file where gzip is not smaller serves raw, still with Vary.
        let tiny_resp = assets
            .select_parts(&Method::GET, "/version.txt", &gz_headers, false)
            .expect("tiny delivery")
            .response(None);
        assert_eq!(tiny_resp.status(), StatusCode::OK);
        assert!(tiny_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert_eq!(tiny_resp.headers()[header::VARY], "Accept-Encoding");

        // Non-compressible PNG does not serve gzip or emit Vary.
        let png_resp = assets
            .select_parts(&Method::GET, "/pwa-icon-192.png", &gz_headers, false)
            .expect("png delivery")
            .response(None);
        assert_eq!(png_resp.status(), StatusCode::OK);
        assert!(png_resp.headers().get(header::CONTENT_ENCODING).is_none());
        assert!(png_resp.headers().get(header::VARY).is_none());
    }
}
