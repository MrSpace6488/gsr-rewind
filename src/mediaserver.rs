//! Tiny loopback HTTP server for videos, thumbnails and filmstrips.
//!
//! WebKitGTK's media player streams poorly from custom URI schemes: with Tauri's asset
//! protocol, large high-bitrate clips stall after a few seconds. Plain HTTP with proper
//! Range support is what its GStreamer backend handles best.
//!
//! Safety: binds 127.0.0.1 only, every URL carries a random per-session token, and only
//! files under the allowed roots (clips folder + cache) are served.
//!
//! URL layout: http://127.0.0.1:<port>/<token>/f/<percent-encoded absolute path>

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

type Roots = Arc<RwLock<Vec<PathBuf>>>;

pub struct MediaServer {
    pub base: String,
    roots: Roots,
}

impl MediaServer {
    pub fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let tok = token();
        let roots: Roots = Arc::new(RwLock::new(Vec::new()));
        let base = format!("http://127.0.0.1:{port}/{tok}");

        let accept_roots = roots.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let roots = accept_roots.clone();
                let tok = tok.clone();
                std::thread::spawn(move || {
                    let _ = serve_connection(conn, &tok, &roots);
                });
            }
        });
        Ok(Self { base, roots })
    }

    /// Replaces the set of folders files may be served from.
    pub fn set_roots(&self, dirs: Vec<PathBuf>) {
        let canon = dirs.into_iter().filter_map(|d| d.canonicalize().ok()).collect();
        *self.roots.write().unwrap() = canon;
    }
}

fn token() -> String {
    let mut buf = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut buf);
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = b.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn content_type(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref() {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        Some("webm") => "video/webm",
        Some("flv") => "video/x-flv",
        Some("ts") => "video/mp2t",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    }
}

/// Parses `bytes=a-b`, `bytes=a-` or `bytes=-n` into an inclusive (start, end).
fn parse_range(h: &str, len: u64) -> Option<(u64, u64)> {
    let last = len.checked_sub(1)?;
    let spec = h.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let n: u64 = b.trim().parse().ok()?;
        (len.saturating_sub(n), last)
    } else {
        let s: u64 = a.trim().parse().ok()?;
        let e = if b.trim().is_empty() { last } else { b.trim().parse::<u64>().ok()?.min(last) };
        (s, e)
    };
    (start <= end).then_some((start, end))
}

/// Resolves a request path to a file inside the allowed roots.
fn resolve(target: &str, tok: &str, roots: &Roots) -> Option<PathBuf> {
    let path_part = target.split('?').next()?;
    let rest = path_part.strip_prefix('/')?.strip_prefix(tok)?.strip_prefix("/f")?;
    let decoded = percent_decode(rest)?;
    let canon = Path::new(&decoded).canonicalize().ok()?;
    let ok = roots.read().unwrap().iter().any(|r| canon.starts_with(r));
    (ok && canon.is_file()).then_some(canon)
}

fn simple(stream: &mut TcpStream, status: &str) -> std::io::Result<()> {
    write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    stream.flush()
}

/// Handles requests on one connection (HTTP/1.1 keep-alive).
fn serve_connection(stream: TcpStream, tok: &str, roots: &Roots) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    let _ = stream.set_nodelay(true);
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    loop {
        // request line
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut parts = line.split_whitespace();
        let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
            return simple(&mut writer, "400 Bad Request");
        };
        let (method, target) = (method.to_string(), target.to_string());

        // headers
        let mut range: Option<String> = None;
        let mut close = false;
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h)? == 0 {
                return Ok(());
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "range" => range = Some(v.trim().to_string()),
                    "connection" => close = v.trim().eq_ignore_ascii_case("close"),
                    _ => {}
                }
            }
        }

        if method != "GET" && method != "HEAD" {
            return simple(&mut writer, "405 Method Not Allowed");
        }
        let Some(path) = resolve(&target, tok, roots) else {
            return simple(&mut writer, "404 Not Found");
        };
        let mut file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(_) => return simple(&mut writer, "404 Not Found"),
        };
        let len = file.metadata()?.len();

        let (status, start, end) = match range.as_deref() {
            Some(r) => match parse_range(r, len) {
                Some((s, e)) => ("206 Partial Content", s, e),
                None => {
                    write!(
                        writer,
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )?;
                    return writer.flush();
                }
            },
            None => ("200 OK", 0, len.saturating_sub(1)),
        };
        let body_len = if len == 0 { 0 } else { end - start + 1 };

        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {body_len}\r\nAccept-Ranges: bytes\r\nCache-Control: no-cache\r\n",
            content_type(&path)
        );
        if status.starts_with("206") {
            head.push_str(&format!("Content-Range: bytes {start}-{end}/{len}\r\n"));
        }
        head.push_str(if close { "Connection: close\r\n\r\n" } else { "Connection: keep-alive\r\n\r\n" });
        writer.write_all(head.as_bytes())?;

        if method == "GET" && body_len > 0 {
            file.seek(SeekFrom::Start(start))?;
            // Errors here are usually the player cancelling a range it no longer needs.
            std::io::copy(&mut (&mut file).take(body_len), &mut writer)?;
        }
        writer.flush()?;
        if close {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 100), Some((0, 99)));
        assert_eq!(parse_range("bytes=10-19", 100), Some((10, 19)));
        assert_eq!(parse_range("bytes=90-500", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=100-", 100), None);
        assert_eq!(parse_range("bytes=5-1", 100), None);
        assert_eq!(parse_range("bytes=0-", 0), None);
    }

    #[test]
    fn decode() {
        assert_eq!(percent_decode("/a%20b/c%28d%29.mp4").as_deref(), Some("/a b/c(d).mp4"));
        assert_eq!(percent_decode("%e2%82%ac").as_deref(), Some("€"));
        assert_eq!(percent_decode("bad%2"), None);
    }
}
