//! A small HTTP server for the pages. Meant for the local computer only.

use super::collector::Collector;
use super::html::{Pages, Sort};
use super::memory::Choice;
use super::Mode;
use crate::Result;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const MAX_CONNECTIONS: usize = 64;
/// For one whole request, however slowly it arrives.
const MAX_WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub kind: &'static str,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

impl Response {
    fn new(status: u16, kind: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            kind,
            location: None,
            body: body.into(),
        }
    }

    fn html(body: String) -> Self {
        Self::new(200, "text/html; charset=utf-8", body)
    }

    fn error(status: u16, text: &str) -> Self {
        Self::new(status, "text/plain; charset=utf-8", text)
    }
}

fn asset(name: &str) -> Option<Response> {
    const SVG: &str = "image/svg+xml";
    let (kind, body): (_, &[u8]) = match name {
        "css/bootstrap.min.css" => ("text/css", include_bytes!("static/bootstrap.min.css")),
        "css/stackcheck.css" => ("text/css", include_bytes!("static/stackcheck.css")),
        "css/style.css" => ("text/css", include_bytes!("static/style.css")),
        "fonts/glyphicons-halflings-regular.woff2" => {
            ("font/woff2", include_bytes!("static/glyphicons.woff2"))
        }
        "icons/Folder_16x.svg" => (SVG, include_bytes!("static/Folder_16x.svg")),
        "icons/FolderOpen_16x.svg" => (SVG, include_bytes!("static/FolderOpen_16x.svg")),
        "icons/Document_16x.svg" => (SVG, include_bytes!("static/Document_16x.svg")),
        "icons/Method_16x.svg" => (SVG, include_bytes!("static/Method_16x.svg")),
        "icons/Field_16x.svg" => (SVG, include_bytes!("static/Field_16x.svg")),
        _ => return None,
    };
    Some(Response::new(200, kind, body))
}

/// Undoes percent-encoding. `form` also turns `+` into a space.
pub(super) fn decode(text: &str, form: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = bytes
            .get(at + 1..at + 3)
            .filter(|_| bytes[at] == b'%')
            .and_then(|h| std::str::from_utf8(h).ok())
            .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match code {
            Some(byte) => {
                out.push(byte);
                at += 2;
            }
            None if form && bytes[at] == b'+' => out.push(b' '),
            None => out.push(bytes[at]),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn field(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| decode(value, true))
}

/// Answers one request. `target` is the part of the address after the host.
pub fn respond(collector: &Collector, method: &str, target: &str, body: &str) -> Response {
    answer(collector, method, target, body, false)
}

/// A page for a file, without the parts that need a server.
pub(super) fn saved(collector: &Collector, target: &str) -> Response {
    answer(collector, "GET", target, "", true)
}

/// Whether a saved page can have this address, without making the page.
pub(super) fn exists(collector: &Collector, target: &str) -> bool {
    let path = target.split('?').next().unwrap_or(target);
    if let Some(path) = path.strip_prefix("/path/") {
        let path = decode(path, false);
        let path = path.trim_end_matches('/');
        return collector.qualified(path).is_some() || collector.element(path).is_some();
    }
    let known = [
        "/",
        "/all/",
        "/code/",
        "/problems/",
        "/stacks/",
        "/advice/",
        "/sizes/",
        "/pointers/",
        "/interrupts/",
        "/memory/",
    ];
    known.contains(&path) || path.strip_prefix("/static/").and_then(asset).is_some()
}

fn answer(collector: &Collector, method: &str, target: &str, body: &str, saved: bool) -> Response {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if !matches!(method, "GET" | "HEAD")
        && !(method == "POST" && matches!(path, "/rack/" | "/crash/"))
    {
        return Response::error(405, "Method not allowed");
    }
    let sort = field(query, "sort")
        .and_then(|s| Sort::parse(&s))
        .unwrap_or(Sort::DEFAULT);
    let pages = Pages {
        collector,
        sort,
        saved,
    };
    match path {
        "/" => return Response::html(pages.overview()),
        "/all/" => return Response::html(pages.all()),
        "/code/" if collector.mode == Mode::Fixed => {
            return Response::html(pages.page("Code", &pages.code()));
        }
        "/problems/" if collector.mode == Mode::Fixed => {
            return Response::html(pages.problems(field(query, "kind").as_deref()));
        }
        "/stacks/" if collector.mode == Mode::Fixed => return Response::html(pages.stack_page()),
        "/search/" if collector.mode == Mode::Fixed => {
            return Response::html(pages.search(&field(query, "q").unwrap_or_default()));
        }
        "/crash/" if collector.mode == Mode::Fixed => {
            return Response::html(pages.crash(&field(body, "registers").unwrap_or_default()));
        }
        "/advice/" if collector.mode == Mode::Fixed => return Response::html(pages.advice()),
        "/sizes/" if collector.mode == Mode::Fixed => return Response::html(pages.size_page()),
        "/pointers/" if collector.mode == Mode::Fixed => return Response::html(pages.pointers()),
        "/interrupts/" if collector.mode == Mode::Fixed => {
            return Response::html(pages.interrupts(field(query, "bits").as_deref()));
        }
        "/memory/" if collector.mode == Mode::Fixed => {
            return Response::html(pages.memory(&Choice {
                mcu: field(query, "mcu"),
                flash: field(query, "flash"),
                ram: field(query, "ram"),
            }));
        }
        "/rack/" => {
            return Response::html(pages.rack(&field(body, "snippet").unwrap_or_default()));
        }
        _ => {}
    }
    if let Some(found) = path.strip_prefix("/static/").and_then(asset) {
        return found;
    }
    if let Some(path) = path.strip_prefix("/path/") {
        let path = decode(path, false);
        let path = path.trim_end_matches('/');
        if let Some(id) = collector.qualified(path) {
            return Response::html(pages.function(id));
        }
        if let Some(id) = collector.element(path) {
            return Response::html(pages.element(id));
        }
    }
    if let Some(name) = path.strip_prefix("/symbol/") {
        if let Some(id) = collector.named(&decode(name, false)) {
            let mut response = Response::error(302, "");
            response.location = Some(pages.symbol_url(id));
            return response;
        }
    }
    Response::error(404, "Not found")
}

/// Whether a `Host` header names this computer by address, or as localhost.
///
/// A web page can point its own domain at 127.0.0.1 and then read answers from
/// a local server. Such a request carries the domain, so it is refused.
pub fn is_local_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok()
}

/// Reads one request: method, target and body.
fn read(
    stream: &mut TcpStream,
    any_host: bool,
) -> std::io::Result<std::result::Result<[String; 3], u16>> {
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    let began = Instant::now();
    let mut searched = 0usize;
    let end = loop {
        let end = data[searched..].windows(4).position(|w| w == b"\r\n\r\n");
        if let Some(at) = end {
            break searched + at + 4;
        }
        searched = data.len().saturating_sub(3);
        let count = stream.read(&mut chunk)?;
        if count == 0 || data.len() + count > MAX_HEAD || began.elapsed() > MAX_WAIT {
            return Ok(Err(400));
        }
        data.extend(&chunk[..count]);
    };
    let head = String::from_utf8_lossy(&data[..end]).into_owned();
    let mut first = head.lines().next().unwrap_or("").split(' ');
    let (Some(method), Some(target)) = (first.next(), first.next()) else {
        return Ok(Err(400));
    };
    let header = |wanted: &str| {
        head.lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value.trim())
    };
    if !any_host && !header("host").is_some_and(is_local_host) {
        return Ok(Err(403));
    }
    let length = header("content-length").map_or(Ok(0), str::parse::<usize>);
    let Ok(length) = length else {
        return Ok(Err(400));
    };
    if length > MAX_BODY {
        return Ok(Err(413));
    }
    let mut body = data.split_off(end);
    while body.len() < length {
        let count = stream.read(&mut chunk)?;
        if count == 0 || began.elapsed() > MAX_WAIT {
            return Ok(Err(400));
        }
        body.extend(&chunk[..count]);
    }
    body.truncate(length);
    let body = String::from_utf8_lossy(&body).into_owned();
    Ok(Ok([method.to_owned(), target.to_owned(), body]))
}

fn write(stream: &mut TcpStream, response: &Response, head_only: bool) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        404 => "Not Found",
        _ => "Error",
    };
    let location = response
        .location
        .as_ref()
        .map_or(String::new(), |url| format!("Location: {url}\r\n"));
    // Names from the firmware end up in the pages, so forbid all scripts.
    write!(
        stream,
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{location}\
         Content-Security-Policy: default-src 'self'; script-src 'none'; style-src 'self' 'unsafe-inline'\r\n\
         X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        response.status,
        response.kind,
        response.body.len()
    )?;
    if !head_only {
        stream.write_all(&response.body)?;
    }
    stream.flush()
}

/// Gives a connection's place back, also after a panic.
struct Place<'a>(&'a AtomicUsize);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Serves pages until the program is stopped. `current` returns the model to
/// show, rebuilt when the firmware changed.
pub fn serve(
    listener: &TcpListener,
    current: impl FnMut() -> Result<Arc<Collector>> + Send,
) -> std::io::Result<()> {
    let current = Mutex::new(current);
    // Behind another address, the user chose who can reach the pages.
    let any_host = !listener.local_addr()?.ip().is_loopback();
    let open = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for stream in listener.incoming() {
            // One failed connection must not stop the server.
            let Ok(mut stream) = stream else {
                continue;
            };
            if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                open.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (current, open) = (&current, &open);
            scope.spawn(move || {
                let _place = Place(open);
                // Browsers open spare connections; do not wait for them forever.
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                let Ok(request) = read(&mut stream, any_host) else {
                    return;
                };
                let (response, head) = match request {
                    Ok([method, target, body]) => {
                        let mut current = current.lock().unwrap_or_else(PoisonError::into_inner);
                        let model = current();
                        drop(current);
                        let response = match model {
                            Ok(model) => respond(&model, &method, &target, &body),
                            Err(error) => Response::error(500, &error.to_string()),
                        };
                        (response, method == "HEAD")
                    }
                    Err(403) => (
                        Response::error(403, "Open this page as localhost or 127.0.0.1"),
                        false,
                    ),
                    Err(status) => (Response::error(status, "Bad request"), false),
                };
                let _ = write(&mut stream, &response, head);
            });
        }
        Ok(())
    })
}
