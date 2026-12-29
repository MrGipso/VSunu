//! Локальный HTTP-сервер для звука (взят из SCAIL-2 Studio).
//!
//! WebKitGTK не проигрывает медиа из `asset://`, поэтому окно берёт файлы с
//! `http://127.0.0.1:<порт>/<ключ>/<путь внутри библиотеки>`. Отдаются только
//! звук из папки библиотеки, только на этом компьютере и только
//! с ключом текущего запуска. `Range` нужен для перемотки.

use std::io::SeekFrom;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener as StdTcpListener};
use std::path::{Path, PathBuf};
use crate::library::SharedRoot;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MAX_HEAD_BYTES: usize = 16 * 1024;

const MEDIA_TYPES: &[(&str, &str)] = &[
    ("wav", "audio/wav"),
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("aac", "audio/aac"),
    ("flac", "audio/flac"),
    ("ogg", "audio/ogg"),
];

pub(crate) struct MediaServer {
    listener: StdTcpListener,
    token: String,
    root: SharedRoot,
}

impl MediaServer {
    /// Binds a loopback port synchronously so the URL is known before the webview loads.
    pub(crate) fn bind(root: SharedRoot) -> std::io::Result<Self> {
        let listener = StdTcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            token: random_token(),
            root,
        })
    }

    pub(crate) fn base_url(&self) -> std::io::Result<String> {
        let port = self.listener.local_addr()?.port();
        Ok(format!("http://127.0.0.1:{port}/{}/", self.token))
    }

    /// Serves requests until the process exits. Must be called inside a tokio runtime.
    pub(crate) async fn serve(self) {
        let Ok(listener) = TcpListener::from_std(self.listener) else {
            eprintln!("media server: cannot register listener with tokio");
            return;
        };
        let token: Arc<str> = Arc::from(self.token);
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                continue;
            };
            if !peer.ip().is_loopback() {
                continue;
            }
            let root = self.root.read().unwrap().canonicalize();
            let (token, Ok(root)) = (Arc::clone(&token), root) else { continue };
            tokio::spawn(async move {
                let _ = handle(stream, &token, &root).await;
            });
        }
    }
}

fn random_token() -> String {
    crate::system::random::<16>().iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug, PartialEq, Eq)]
struct Request {
    head_only: bool,
    target: String,
    range: Option<String>,
}

fn parse_request(head: &str) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?;
    let target = request_line.next()?.to_string();
    let head_only = match method {
        "GET" => false,
        "HEAD" => true,
        _ => return None,
    };
    let range = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("range"))
        .map(|(_, value)| value.trim().to_string());
    Some(Request {
        head_only,
        target,
        range,
    })
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn media_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    MEDIA_TYPES
        .iter()
        .find(|(known, _)| *known == extension)
        .map(|(_, mime)| *mime)
}

/// `/<ключ>/<путь внутри библиотеки>[?запрос]` → файл, который можно отдать.
fn resolve_target(target: &str, token: &str, root: &Path) -> Option<(PathBuf, &'static str)> {
    let without_query = target.split(['?', '#']).next()?;
    let rest = without_query.strip_prefix('/')?;
    let (given_token, encoded) = rest.split_once('/')?;
    if !constant_time_eq(given_token.as_bytes(), token.as_bytes()) {
        return None;
    }
    let canonical = root.join(percent_decode(encoded)?).canonicalize().ok()?;
    if !canonical.starts_with(root) {
        return None;
    }
    let mime = media_type(&canonical)?;
    canonical.is_file().then_some((canonical, mime))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// Parses a single `bytes=` range against `length`. `Err(())` means unsatisfiable.
fn parse_range(header: &str, length: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    if spec.contains(',') {
        return Ok(None); // multipart ranges: serve the whole file instead
    }
    let (start, end) = spec.split_once('-').ok_or(())?;
    let (start, end) = match (start.trim(), end.trim()) {
        ("", "") => return Err(()),
        ("", suffix) => {
            let suffix: u64 = suffix.parse().map_err(|_| ())?;
            if suffix == 0 {
                return Err(());
            }
            (
                length.saturating_sub(suffix),
                length.checked_sub(1).ok_or(())?,
            )
        }
        (start, "") => (
            start.parse().map_err(|_| ())?,
            length.checked_sub(1).ok_or(())?,
        ),
        (start, end) => {
            let start: u64 = start.parse().map_err(|_| ())?;
            let end: u64 = end.parse().map_err(|_| ())?;
            (start, end.min(length.saturating_sub(1)))
        }
    };
    if start >= length || start > end {
        return Err(());
    }
    Ok(Some((start, end)))
}

async fn write_status(stream: &mut TcpStream, status: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n"
    );
    stream.write_all(response.as_bytes()).await
}

async fn handle(mut stream: TcpStream, token: &str, root: &Path) -> std::io::Result<()> {
    let mut head = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 2048];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(());
        }
        head.extend_from_slice(&chunk[..read]);
        if head.len() > MAX_HEAD_BYTES {
            return write_status(&mut stream, "431 Request Header Fields Too Large").await;
        }
    }
    let head = String::from_utf8_lossy(&head);
    let Some(request) = parse_request(&head) else {
        return write_status(&mut stream, "405 Method Not Allowed").await;
    };
    let Some((path, mime)) = resolve_target(&request.target, token, root) else {
        return write_status(&mut stream, "404 Not Found").await;
    };
    let mut file = tokio::fs::File::open(&path).await?;
    let length = file.metadata().await?.len();
    let range = match request
        .range
        .as_deref()
        .map(|value| parse_range(value, length))
    {
        None | Some(Ok(None)) => None,
        Some(Ok(Some(range))) => Some(range),
        Some(Err(())) => {
            let response = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{length}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            return stream.write_all(response.as_bytes()).await;
        }
    };
    let (status, start, body_length, content_range) = match range {
        Some((start, end)) => (
            "206 Partial Content",
            start,
            end - start + 1,
            format!("Content-Range: bytes {start}-{end}/{length}\r\n"),
        ),
        None => ("200 OK", 0, length, String::new()),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {body_length}\r\n{content_range}Accept-Ranges: bytes\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(response.as_bytes()).await?;
    if !request.head_only {
        file.seek(SeekFrom::Start(start)).await?;
        tokio::io::copy(&mut file.take(body_length), &mut stream).await?;
    }
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-1445", 10_000), Ok(Some((0, 1445))));
        assert_eq!(parse_range("bytes=9000-", 10_000), Ok(Some((9000, 9999))));
        assert_eq!(parse_range("bytes=-500", 10_000), Ok(Some((9500, 9999))));
        assert_eq!(parse_range("bytes=10000-", 10_000), Err(()));
    }

    #[test]
    fn serves_only_media_inside_the_library() {
        let base = std::env::temp_dir().join(format!("vsunu_media_{}", std::process::id()));
        let root = base.join("библиотека");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Трек 1.flac"), b"x").unwrap();
        std::fs::write(root.join("track.json"), b"x").unwrap();
        std::fs::write(base.join("secret.flac"), b"x").unwrap();
        let root = root.canonicalize().unwrap();
        let get = |path: &str, token: &str| resolve_target(&format!("/{token}/{path}"), "key", &root);
        assert_eq!(get("%D0%A2%D1%80%D0%B5%D0%BA%201.flac?t=1", "key").unwrap().1, "audio/flac");
        assert!(get("%D0%A2%D1%80%D0%B5%D0%BA%201.flac", "bad").is_none());
        assert!(get("track.json", "key").is_none());
        assert!(get("..%2Fsecret.flac", "key").is_none());
        let outside = base.join("secret.flac").to_string_lossy().replace(std::path::MAIN_SEPARATOR, "%2F");
        assert!(get(&outside, "key").is_none());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
