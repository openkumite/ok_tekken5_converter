//! A small file server for the viewer, for this computer only. It answers byte ranges, which browsers need to seek in
//! movies.
use anyhow::{Result, bail};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};

pub fn run(root: &Path, port: u16) -> Result<()> {
    if !root.join("manifest.json").is_file() {
        bail!("{} has no manifest.json: convert the disc there first", root.display());
    }
    let l = TcpListener::bind(("127.0.0.1", port))?;
    println!("http://127.0.0.1:{port}/  (Ctrl+C stops it)");
    for s in l.incoming().flatten() {
        let root = root.to_path_buf();
        std::thread::spawn(move || answer(s, &root)); // a browser that hangs up early is no error
    }
    Ok(())
}

/// The file of a request path, if it stays inside `root`.
fn file(root: &Path, url: &str) -> Option<PathBuf> {
    let url = url.split(['?', '#']).next()?.trim_start_matches('/');
    // the converter's names need no unescaping
    let p = Path::new(if url.is_empty() { "index.html" } else { url });
    p.components().all(|c| matches!(c, Component::Normal(_))).then(|| root.join(p)).filter(|p| p.is_file())
}

/// "bytes=a-b", "bytes=a-" or "bytes=-n" as first and last byte.
fn range(h: &str, len: u64) -> Option<(u64, u64)> {
    let (a, b) = h.trim().strip_prefix("bytes=")?.split_once('-')?;
    let end = len.checked_sub(1)?;
    let (a, b) = match (a.parse().ok(), b.parse::<u64>().ok()) {
        (Some(a), b) => (a, b.unwrap_or(end).min(end)),
        (None, Some(n)) => (len.saturating_sub(n), end),
        _ => return None,
    };
    (a <= b).then_some((a, b))
}

fn answer(mut s: TcpStream, root: &Path) -> Result<()> {
    let mut r = BufReader::new(s.try_clone()?);
    loop {
        let (mut first, mut wanted) = (String::new(), None);
        if r.read_line(&mut first)? == 0 {
            return Ok(());
        }
        loop {
            let mut h = String::new();
            if r.read_line(&mut h)? == 0 || h.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':')
                && k.eq_ignore_ascii_case("range")
            {
                wanted = Some(v.to_string());
            }
        }
        let mut words = first.split_whitespace();
        let (method, url) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let Some(p) = file(root, url).filter(|_| matches!(method, "GET" | "HEAD")) else {
            s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")?;
            continue;
        };
        let mut f = std::fs::File::open(&p)?;
        let len = f.metadata()?.len();
        let kind = match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "html" => "text/html; charset=utf-8",
            "js" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "json" => "application/json",
            "png" => "image/png",
            "ogg" => "audio/ogg",
            "mp4" => "video/mp4",
            "glb" => "model/gltf-binary",
            _ => "application/octet-stream",
        };
        let part = wanted.and_then(|w| range(&w, len));
        let (a, n) = part.map_or((0, len), |(a, b)| (a, b - a + 1));
        let head =
            part.map_or("200 OK".into(), |(a, b)| format!("206 Partial Content\r\nContent-Range: bytes {a}-{b}/{len}"));
        write!(
            s,
            "HTTP/1.1 {head}\r\nContent-Type: {kind}\r\nContent-Length: {n}\r\nAccept-Ranges: bytes\r\nCache-Control: no-cache\r\n\r\n"
        )?;
        if method == "GET" {
            f.seek(SeekFrom::Start(a))?;
            std::io::copy(&mut f.take(n), &mut s)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_and_paths() {
        assert_eq!(range("bytes=2-5", 10), Some((2, 5)));
        assert_eq!(range("bytes=4-", 10), Some((4, 9)));
        assert_eq!(range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(range("bytes=0-99", 10), Some((0, 9)));
        assert_eq!(range("bytes=10-", 10), None);
        assert_eq!(range("bytes=0-", 0), None);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(file(root, "/src/main.rs?x").is_some());
        assert!(
            file(root, "/../../etc/hosts").is_none()
                && file(root, "//etc/hosts").is_none()
                && file(root, "/src").is_none()
        );
    }
}
