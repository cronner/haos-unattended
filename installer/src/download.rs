//! HTTPS download with retry, HTTP `Range` resume and response validation.
//!
//! The image is always downloaded to a file first (RAM staging, see the
//! pipeline); it is never piped straight to a disk. Every attempt resumes
//! from the bytes already on disk with `Range: bytes=N-`.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::console::Logger;
use crate::diskio::MIB;

pub const MAX_ATTEMPTS: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadResult {
    pub size: u64,
    pub sha256: [u8; 32],
}

pub fn hex32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

pub fn finalize32(hasher: Sha256) -> [u8; 32] {
    let out = hasher.finalize();
    let mut a = [0u8; 32];
    a.copy_from_slice(&out);
    a
}

fn user_agent() -> String {
    format!("haos-installer/{}", env!("CARGO_PKG_VERSION"))
}

/// Agent for API calls (short timeouts).
pub fn api_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(15))
        .timeout_write(Duration::from_secs(10))
        .redirects(5)
        .user_agent(&user_agent())
        .build()
}

/// Agent for the image download (60 s read timeout so a stalled connection
/// is detected and retried with Range resume).
pub fn new_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .timeout_write(Duration::from_secs(30))
        .redirects(10)
        .user_agent(&user_agent())
        .build()
}

/// Parses `Content-Range: bytes <start>-<end>/<total|*>`.
pub fn parse_content_range(h: &str) -> Option<(u64, u64, Option<u64>)> {
    let h = h.trim();
    let rest = if h.len() >= 6 && h[..6].eq_ignore_ascii_case("bytes ") {
        h[6..].trim()
    } else {
        return None;
    };
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.trim().split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end: u64 = end.trim().parse().ok()?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    if end < start || total.map(|t| end >= t).unwrap_or(false) {
        return None;
    }
    Some((start, end, total))
}

/// Only binary content types are accepted for the image download. An HTML
/// error or captive-portal page is rejected before anything is written.
pub fn content_type_allowed(ct: &str) -> bool {
    let base = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(
        base.as_str(),
        "application/octet-stream" | "binary/octet-stream" | "application/x-xz" | "application/x-lzma"
    )
}

/// Parses a `.sha256` file: the first token with 64 hex digits wins
/// (`sha256sum` format, `hash  file` or `hash *file`).
pub fn parse_sha256_text(text: &str) -> Option<[u8; 32]> {
    for tok in text.split_whitespace() {
        let t = tok.trim_start_matches('*');
        if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
            let mut out = [0u8; 32];
            for i in 0..32 {
                out[i] = u8::from_str_radix(&t[2 * i..2 * i + 2], 16).ok()?;
            }
            return Some(out);
        }
        if t.len() > 200 {
            break;
        }
    }
    None
}

/// SHA256 and length of a file on disk.
pub fn file_sha256(path: &Path) -> Result<(u64, [u8; 32]), String> {
    let mut f = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; MIB as usize];
    let mut total = 0u64;
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, finalize32(hasher)))
}

fn sleep_backoff(attempt: u32) {
    let secs = 1 + attempt as u64;
    std::thread::sleep(Duration::from_secs(secs));
}

/// Fetches a small text document (API JSON) with a size cap.
pub fn fetch_text(agent: &ureq::Agent, url: &str, max_len: usize) -> Result<String, String> {
    let resp = match agent.get(url).set("Accept", "application/json").call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => return Err(format!("HTTP {code} for {url}")),
        Err(e) => return Err(format!("request failed for {url}: {e}")),
    };
    let len: usize = resp
        .header("Content-Length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > max_len {
        return Err(format!("response from {url} is too large ({len} bytes)"));
    }
    let mut s = String::new();
    resp.into_reader()
        .take(max_len as u64 + 1)
        .read_to_string(&mut s)
        .map_err(|e| format!("cannot read response from {url}: {e}"))?;
    if s.len() > max_len {
        return Err(format!("response from {url} exceeds {max_len} bytes"));
    }
    Ok(s)
}

/// HEAD request: validates status and Content-Type and returns
/// `(Content-Length, Content-Type)`.
pub fn head_info(agent: &ureq::Agent, url: &str) -> Result<(u64, String), String> {
    let resp = match agent.head(url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => return Err(format!("HEAD {url}: HTTP {code}")),
        Err(e) => return Err(format!("HEAD {url}: {e}")),
    };
    if resp.status() != 200 {
        return Err(format!("HEAD {url}: unexpected HTTP status {}", resp.status()));
    }
    let ct = resp.header("Content-Type").unwrap_or("").to_string();
    if !content_type_allowed(&ct) {
        return Err(format!(
            "HEAD {url}: unexpected Content-Type {ct:?}; refusing to download"
        ));
    }
    let size: u64 = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| format!("HEAD {url}: no usable Content-Length"))?;
    if size == 0 {
        return Err(format!("HEAD {url}: Content-Length is 0"));
    }
    Ok((size, ct))
}

/// HTTP 200/206 response headers and reader for one download attempt.
struct AttemptResponse {
    total: Option<u64>,
    start: u64,
    reader: Box<dyn Read + Send + Sync + 'static>,
}

fn open_attempt(
    agent: &ureq::Agent,
    url: &str,
    have: u64,
) -> Result<AttemptResponse, OpenOutcome> {
    let mut req = agent.get(url);
    if have > 0 {
        req = req.set("Range", &format!("bytes={have}-"));
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(416, _)) if have > 0 => return Err(OpenOutcome::Restart("HTTP 416 for resume range; restarting from zero".into())),
        Err(ureq::Error::Status(code, _)) if code == 408 || code == 425 || code == 429 || code >= 500 => {
            return Err(OpenOutcome::Retry(format!("HTTP {code}")))
        }
        Err(ureq::Error::Status(code, _)) => return Err(OpenOutcome::Fatal(format!("download failed: HTTP {code} for {url}"))),
        Err(e) => return Err(OpenOutcome::Retry(format!("{e}"))),
    };
    let status = resp.status();
    let ct = resp.header("Content-Type").unwrap_or("").to_string();
    if !content_type_allowed(&ct) {
        return Err(OpenOutcome::Fatal(format!(
            "download refused: unexpected Content-Type {ct:?} for {url}"
        )));
    }
    let (start, total) = if status == 206 {
        match resp.header("Content-Range").and_then(parse_content_range) {
            Some((s, _e, t)) => {
                if s != have {
                    return Err(OpenOutcome::Fatal(format!(
                        "download refused: server resumed at byte {s}, expected byte {have}"
                    )));
                }
                (s, t)
            }
            None => {
                return Err(OpenOutcome::Fatal(format!(
                    "download refused: HTTP 206 without a valid Content-Range header on {url}"
                )))
            }
        }
    } else if status == 200 {
        (0u64, resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok()))
    } else {
        return Err(OpenOutcome::Fatal(format!(
            "download refused: unexpected HTTP status {status} for {url}"
        )));
    };
    Ok(AttemptResponse {
        total,
        start,
        reader: resp.into_reader(),
    })
}

enum OpenOutcome {
    Restart(String),
    Retry(String),
    Fatal(String),
}

/// Downloads `url` to `dest` with retry and `Range` resume.
pub fn download(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    expected_size: Option<u64>,
    log: &Logger,
) -> Result<DownloadResult, String> {
    let mut last_err = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        let have = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        let attempt_resp = match open_attempt(agent, url, have) {
            Ok(r) => r,
            Err(OpenOutcome::Fatal(e)) => return Err(e),
            Err(OpenOutcome::Restart(msg)) => {
                last_err = msg.clone();
                log.warn(&format!("download: {msg}"));
                let _ = std::fs::remove_file(dest);
                continue;
            }
            Err(OpenOutcome::Retry(msg)) => {
                last_err = msg;
                log.warn(&format!(
                    "download attempt {attempt}/{MAX_ATTEMPTS} failed: {last_err}"
                ));
                if attempt < MAX_ATTEMPTS {
                    sleep_backoff(attempt);
                }
                continue;
            }
        };
        let have_now_start = attempt_resp.start;
        if have_now_start > 0 {
            log.info(&format!(
                "download: resuming at {} of {} MiB",
                have_now_start / MIB,
                attempt_resp.total.map(|t| format!("{}", t / MIB)).unwrap_or_else(|| "?".into())
            ));
        }
        let mut file = if have_now_start > 0 {
            OpenOptions::new()
                .append(true)
                .open(dest)
                .map_err(|e| format!("cannot open {} for resume: {e}", dest.display()))?
        } else {
            File::create(dest).map_err(|e| format!("cannot create {}: {e}", dest.display()))?
        };
        let mut have_now = have_now_start;
        let mut reader = attempt_resp.reader;
        let mut buf = vec![0u8; 256 * 1024];
        let mut last_report = Instant::now();
        let mut read_err: Option<String> = None;
        let started = Instant::now();
        let started_bytes = have_now_start;
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    file.write_all(&buf[..n]).map_err(|e| {
                        format!(
                            "cannot write {} (is there enough free RAM?): {e}",
                            dest.display()
                        )
                    })?;
                    have_now += n as u64;
                    if last_report.elapsed() >= Duration::from_secs(3) {
                        last_report = Instant::now();
                        let speed = (have_now - started_bytes) as f64
                            / MIB as f64
                            / started.elapsed().as_secs_f64().max(0.001);
                        match attempt_resp.total {
                            Some(t) if t > 0 => log.info(&format!(
                                "download: {} / {} MiB ({}%), {:.1} MiB/s",
                                have_now / MIB,
                                t / MIB,
                                (have_now.min(t) * 100) / t,
                                speed
                            )),
                            _ => log.info(&format!("download: {} MiB, {:.1} MiB/s", have_now / MIB, speed)),
                        }
                    }
                }
                Err(e) => {
                    read_err = Some(format!("{e}"));
                    break;
                }
            }
        }
        let _ = file.flush();
        drop(file);
        if let Some(e) = read_err {
            last_err = format!("connection lost after {have_now} bytes: {e}");
            log.warn(&format!(
                "download attempt {attempt}/{MAX_ATTEMPTS} interrupted: {last_err} (partial file kept for resume)"
            ));
            if attempt < MAX_ATTEMPTS {
                sleep_backoff(attempt);
            }
            continue;
        }
        let expected = attempt_resp.total.or(expected_size);
        let complete = match expected {
            Some(t) => have_now == t,
            None => true,
        };
        if !complete {
            last_err = format!(
                "size mismatch: got {have_now} bytes, expected {}",
                expected.map(|v| v.to_string()).unwrap_or_else(|| "unknown".into())
            );
            log.warn(&format!(
                "download attempt {attempt}/{MAX_ATTEMPTS}: {last_err}"
            ));
            if attempt < MAX_ATTEMPTS {
                sleep_backoff(attempt);
            }
            continue;
        }
        let (size, sha256) = file_sha256(dest)?;
        if let Some(want) = expected_size {
            if size != want {
                return Err(format!(
                    "downloaded file is {size} bytes, expected {want} bytes"
                ));
            }
        }
        log.info(&format!(
            "download: complete, {} MiB in {:.1} s",
            size / MIB,
            started.elapsed().as_secs_f64()
        ));
        return Ok(DownloadResult { size, sha256 });
    }
    Err(format!(
        "download failed after {MAX_ATTEMPTS} attempts: {last_err}"
    ))
}

/// Looks for an official `<url>.sha256` sidecar. `Ok(None)` means upstream
/// does not publish one (HTTP 404/403): HAOS releases currently ship no
/// checksum file for `.img.xz`, so the xz stream checksums are the primary
/// integrity check in that case.
pub fn try_fetch_sha256_sidecar(agent: &ureq::Agent, url: &str) -> Result<Option<[u8; 32]>, String> {
    let side = format!("{url}.sha256");
    match agent.get(&side).call() {
        Ok(r) if r.status() == 200 => {
            let mut s = String::new();
            r.into_reader()
                .take(4096)
                .read_to_string(&mut s)
                .map_err(|e| format!("cannot read {side}: {e}"))?;
            parse_sha256_text(&s)
                .map(Some)
                .ok_or_else(|| format!("{side} does not contain a SHA256 checksum"))
        }
        Ok(_) => Ok(None),
        Err(ureq::Error::Status(404, _)) | Err(ureq::Error::Status(403, _)) => Ok(None),
        Err(ureq::Error::Status(code, _)) => Err(format!("HTTP {code} for {side}")),
        Err(e) => Err(format!("request failed for {side}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn test_logger() -> Logger {
        Logger::new(None)
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("haos-dl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Unique per test: the name includes the test's own file name.
        dir.join(format!("{}-{}", std::thread::current().name().unwrap_or("t").replace("::", "_"), name))
    }

    #[test]
    fn parses_content_range() {
        assert_eq!(parse_content_range("bytes 100-199/1000"), Some((100, 199, Some(1000))));
        assert_eq!(parse_content_range("BYTES 0-0/1"), Some((0, 0, Some(1))));
        assert_eq!(parse_content_range("bytes 538830008-538830907/538830908"), Some((538830008, 538830907, Some(538830908))));
        assert_eq!(parse_content_range("bytes 10-19/*"), Some((10, 19, None)));
        assert_eq!(parse_content_range("bytes */1000"), None);
        assert_eq!(parse_content_range("bytes 20-10/100"), None);
        assert_eq!(parse_content_range("bytes 0-100/100"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn content_type_whitelist() {
        assert!(content_type_allowed("application/octet-stream"));
        assert!(content_type_allowed("application/octet-stream; charset=binary"));
        assert!(content_type_allowed("binary/octet-stream"));
        assert!(content_type_allowed("application/x-xz"));
        assert!(!content_type_allowed("text/html"));
        assert!(!content_type_allowed("text/html; charset=utf-8"));
        assert!(!content_type_allowed("application/json"));
        assert!(!content_type_allowed(""));
    }

    #[test]
    fn parses_sha256_sidecars() {
        let h = "ab".repeat(32);
        assert_eq!(parse_sha256_text(&format!("{h}  haos.img.xz\n")).map(|x| hex32(&x)).as_deref(), Some(h.as_str()));
        assert_eq!(parse_sha256_text(&format!("{h} *haos.img.xz")).map(|x| hex32(&x)).as_deref(), Some(h.as_str()));
        assert_eq!(parse_sha256_text(&format!("SHA256 (haos.img.xz) = {h}")).map(|x| hex32(&x)).as_deref(), Some(h.as_str()));
        assert_eq!(parse_sha256_text("not a hash"), None);
        assert_eq!(parse_sha256_text(""), None);
    }

    #[test]
    fn hex_formatting() {
        let mut b = [0u8; 32];
        b[0] = 0xab;
        b[31] = 0x01;
        let s = hex32(&b);
        assert_eq!(s.len(), 64);
        assert!(s.starts_with("ab00"));
        assert!(s.ends_with("01"));
    }

    /// Tiny HTTP server: serves one prepared response per connection, then exits.
    fn spawn_server(responses: Vec<Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        std::thread::spawn(move || {
            let mut idx = 0usize;
            let start = Instant::now();
            while idx < responses.len() && start.elapsed() < Duration::from_secs(20) && !stop2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut req = [0u8; 4096];
                        let _ = stream.read(&mut req);
                        let _ = stream.write_all(&responses[idx]);
                        let _ = stream.flush();
                        idx += 1;
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        format!("http://{addr}/image")
    }

    fn http_response(status_line: &str, extra_headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut r = format!("HTTP/1.1 {status_line}\r\n");
        for (k, v) in extra_headers {
            r.push_str(&format!("{k}: {v}\r\n"));
        }
        r.push_str("Connection: close\r\n\r\n");
        let mut out = r.into_bytes();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn resumes_an_interrupted_download_with_range() {
        let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let cut = 100_000usize;
        let first = http_response(
            "200 OK",
            &[
                ("Content-Type", "application/octet-stream"),
                ("Content-Length", &payload.len().to_string()),
            ],
            &payload[..cut],
        );
        let rest = &payload[cut..];
        let second = http_response(
            "206 Partial Content",
            &[
                ("Content-Type", "application/octet-stream"),
                ("Content-Range", &format!("bytes {cut}-{}/{}", payload.len() - 1, payload.len())),
                ("Content-Length", &rest.len().to_string()),
            ],
            rest,
        );
        let url = spawn_server(vec![first, second]);
        let dest = temp_path("resume.img.xz");
        let _ = std::fs::remove_file(&dest);
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout_read(Duration::from_secs(5))
            .build();
        let log = test_logger();
        let res = download(&agent, &url, &dest, Some(payload.len() as u64), &log).unwrap();
        assert_eq!(res.size, payload.len() as u64);
        let on_disk = std::fs::read(&dest).unwrap();
        assert_eq!(on_disk, payload);
        let mut hasher = Sha256::new();
        hasher.update(&payload);
        assert_eq!(res.sha256, finalize32(hasher));
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn rejects_html_error_pages_before_writing() {
        let body = b"<html><body>Rate limited</body></html>";
        let resp = http_response(
            "200 OK",
            &[("Content-Type", "text/html; charset=utf-8"), ("Content-Length", &body.len().to_string())],
            body,
        );
        let url = spawn_server(vec![resp]);
        let dest = temp_path("html.bin");
        let _ = std::fs::remove_file(&dest);
        let agent = ureq::AgentBuilder::new().timeout_read(Duration::from_secs(5)).build();
        let log = test_logger();
        let err = download(&agent, &url, &dest, None, &log).unwrap_err();
        assert!(err.contains("Content-Type"), "{err}");
        assert!(!dest.exists(), "no file must be created for a rejected response");
    }

    #[test]
    fn reports_http_404_without_retrying() {
        let resp = http_response("404 Not Found", &[("Content-Type", "text/plain")], b"not found");
        let url = spawn_server(vec![resp]);
        let dest = temp_path("missing.bin");
        let _ = std::fs::remove_file(&dest);
        let agent = ureq::AgentBuilder::new().timeout_read(Duration::from_secs(5)).build();
        let log = test_logger();
        let err = download(&agent, &url, &dest, None, &log).unwrap_err();
        assert!(err.contains("HTTP 404"), "{err}");
    }
}
