//! Loopback-only, one request per connection. The test and measurement
//! servers deliberately expose different data and authentication policies.
use gtk::{gio, glib, prelude::*};
use std::{
    collections::BTreeMap,
    fmt::{Display, Write as _},
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const START: &str = "<D:multistatus xmlns:D=\"DAV:\">";
const END: &str = "</D:multistatus>";
const METADATA: &str = concat!(
    "<D:getcontentlength>4096</D:getcontentlength>",
    "<D:getcontenttype>text/plain</D:getcontenttype>",
    "<D:getlastmodified>Fri, 01 Dec 2023 00:00:00 GMT</D:getlastmodified>"
);

fn resource(xml: &mut String, path: impl Display, folder: bool, metadata: &str) {
    let kind = if folder { "<D:collection/>" } else { "" };
    write!(
        xml,
        "<D:response><D:href>{path}</D:href><D:propstat><D:prop>\
         <D:resourcetype>{kind}</D:resourcetype>{metadata}</D:prop>\
         <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
    )
    .unwrap();
}

fn listing(count: usize) -> String {
    let mut entries = String::new();
    for n in 0..count {
        resource(
            &mut entries,
            format_args!("/entry-{n:06}.txt"),
            false,
            METADATA,
        );
        // All fixture names have the same length. Keep one shared buffer
        // for every depth-one request, with no per-entry allocations.
        if n == 0 {
            entries.reserve_exact((count - 1) * entries.len());
        }
    }
    entries
}

struct Request {
    method: String,
    path: String,
    children: bool,
    authorized: bool,
    range: Option<usize>,
}

fn request(input: impl Read, auth: Option<&str>) -> io::Result<Request> {
    let mut input = BufReader::new(input);
    let mut headers = input.by_ref().take(16 * 1024).lines();
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let first = headers.next().ok_or_else(invalid)??;
    let mut parts = first.split_ascii_whitespace();
    let mut req = Request {
        method: parts.next().ok_or_else(invalid)?.to_owned(),
        path: parts.next().ok_or_else(invalid)?.to_owned(),
        children: false,
        authorized: auth.is_none(),
        range: None,
    };
    let mut length = 0;
    loop {
        let line = headers.next().ok_or_else(invalid)??;
        if line.is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').ok_or_else(invalid)?;
        let value = value.trim();
        if key.eq_ignore_ascii_case("depth") {
            req.children = value == "1";
        } else if key.eq_ignore_ascii_case("range") {
            req.range = value
                .strip_prefix("bytes=")
                .and_then(|s| s.strip_suffix('-'))
                .and_then(|s| s.parse().ok());
        } else if key.eq_ignore_ascii_case("content-length") {
            length = value.parse::<u64>().map_err(|_| invalid())?;
        } else if key.eq_ignore_ascii_case("authorization") && auth == Some(value) {
            req.authorized = true;
        }
    }
    if length > 1024 * 1024 || io::copy(&mut input.take(length), &mut io::sink())? != length {
        return Err(invalid());
    }
    Ok(req)
}

// A directly addressed synthetic file keeps the navigation fixture's
// root listing unchanged. Each 8 KiB block has a different byte value.
fn download(req: &Request, mut out: impl Write) -> io::Result<bool> {
    const SIZE: usize = 512 * 1024;
    const TAG: &str = "\"odyssey-test-1\"";
    if req.method == "PROPFIND" {
        let mut xml = String::from(START);
        resource(
            &mut xml,
            "/resume.bin",
            false,
            &format!(
                "<D:getcontentlength>{SIZE}</D:getcontentlength><D:getetag>{TAG}</D:getetag><D:getcontenttype>application/octet-stream</D:getcontenttype>"
            ),
        );
        write!(
            out,
            "HTTP/1.0 207 Multi-Status\r\nContent-Type: application/xml\r\n\r\n{xml}{END}"
        )?;
        return Ok(false);
    }
    let start = req.range.unwrap_or(0);
    if start >= SIZE {
        write!(
            out,
            "HTTP/1.0 416 Range Not Satisfiable\r\nContent-Range: bytes */{SIZE}\r\nContent-Length: 0\r\n\r\n"
        )?;
        return Ok(false);
    }
    if req.range.is_some() {
        write!(
            out,
            "HTTP/1.0 206 Partial Content\r\nContent-Range: bytes {start}-{}/{SIZE}\r\n",
            SIZE - 1
        )?;
    } else {
        write!(out, "HTTP/1.0 200 OK\r\n")?;
    }
    write!(
        out,
        "ETag: {TAG}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
        SIZE - start
    )?;
    if req.method == "GET" {
        for n in (start / 8192)..(SIZE / 8192) {
            let block = [n as u8; 8192];
            out.write_all(&block[start.saturating_sub(n * 8192)..])?;
        }
    }
    Ok(false)
}

fn reply(req: &Request, mut out: impl Write, listing: Option<&str>) -> io::Result<bool> {
    let path = req.path.trim_end_matches('/');
    let status = if !req.authorized {
        "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"share\""
    } else if req.method == "OPTIONS" {
        "200 OK\r\nDAV: 1\r\nAllow: OPTIONS, PROPFIND, GET, HEAD"
    } else if req.method != "PROPFIND" {
        "405 Method Not Allowed"
    } else if listing.is_none() && path == "/denied" {
        "403 Forbidden"
    } else if listing.is_none() && !matches!(path, "" | "/large") {
        "404 Not Found"
    } else {
        let mut xml =
            format!("HTTP/1.0 207 Multi-Status\r\nContent-Type: application/xml\r\n\r\n{START}");
        if let Some(entries) = listing {
            let folder = req.path == "/";
            resource(
                &mut xml,
                glib::markup_escape_text(&req.path),
                folder,
                METADATA,
            );
            out.write_all(xml.as_bytes())?;
            if folder && req.children {
                out.write_all(entries.as_bytes())?;
            }
        } else {
            resource(&mut xml, format_args!("{path}/"), true, "");
            if req.children {
                if path == "/large" {
                    out.write_all(xml.as_bytes())?;
                    out.flush()?;
                    return Ok(true);
                }
                for child in ["/Quarter%20Notes.txt", "/large/", "/denied/"] {
                    resource(&mut xml, child, child.ends_with('/'), "");
                }
            }
            out.write_all(xml.as_bytes())?;
        }
        out.write_all(END.as_bytes())?;
        return Ok(false);
    };
    write!(out, "HTTP/1.0 {status}\r\nContent-Length: 0\r\n\r\n")?;
    Ok(false)
}

// The GVfs download stream doesn't inherit the certificate decision
// from the DAV mount. Keep this fixture loopback-only and credential-free.
pub(super) fn serve_download(port: u16) -> Result {
    let marker = std::env::var("ODYSSEY_TEST_RANGE")?;
    for stream in TcpListener::bind((Ipv4Addr::LOCALHOST, port))?.incoming() {
        let stream = stream?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let Ok(req) = request(&stream, None) else {
            continue;
        };
        if req.path.trim_end_matches('/') == "/resume.bin"
            && matches!(req.method.as_str(), "PROPFIND" | "GET" | "HEAD")
        {
            if req.method == "GET" {
                std::fs::write(&marker, req.range.unwrap_or(0).to_string())?;
            }
            let _ = download(&req, &stream);
        } else {
            let _ = reply(&req, &stream, None);
        }
    }
    Ok(())
}

pub(super) fn authenticated(port: u16) -> Result {
    let password = std::env::var("ODYSSEY_PASSWORD")?;
    let auth = format!(
        "Basic {}",
        glib::base64_encode(format!("reader:{password}").as_bytes())
    );
    let cert = gio::TlsCertificate::from_files("cert", "key")?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    for stream in listener.incoming() {
        let socket = gio::Socket::from_fd(stream?.into())?;
        socket.set_timeout(5);
        let connection = socket.connection_factory_create_connection();
        let tls = gio::TlsServerConnection::new(&connection, Some(&cert))?;
        // The readiness probe and the rejected certificate both disconnect early.
        if tls.handshake(gio::Cancellable::NONE).is_err() {
            continue;
        }
        if let Ok(req) = request(tls.input_stream().into_read(), Some(&auth))
            && matches!(
                reply(&req, tls.output_stream().into_write(), None),
                Ok(true)
            )
        {
            // Simulate connection loss mid-listing and leave the port offline.
            return Ok(());
        }
        let _ = tls.close(gio::Cancellable::NONE);
    }
    Ok(())
}

pub(super) fn measure(count: usize, run: impl FnOnce(u16) -> Result) -> Result {
    let entries = listing(count);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let addr = listener.local_addr()?;
    let requests = Mutex::new(BTreeMap::<String, usize>::new());
    let done = AtomicBool::new(false);
    thread::scope(|scope| -> Result {
        let server = scope.spawn(|| -> io::Result<()> {
            for stream in listener.incoming() {
                let stream = stream?;
                if done.load(Ordering::Acquire) {
                    break;
                }
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                stream.set_write_timeout(Some(Duration::from_secs(30)))?;
                let entries = &entries;
                let requests = &requests;
                scope.spawn(move || {
                    if let Ok(req) = request(&stream, None) {
                        *requests
                            .lock()
                            .unwrap()
                            .entry(req.method.clone())
                            .or_default() += 1;
                        thread::sleep(Duration::from_millis(10));
                        let _ = reply(&req, &stream, Some(entries));
                    }
                });
            }
            Ok(())
        });
        let outcome = run(addr.port());
        done.store(true, Ordering::Release);
        // Wake accept without polling during the timing run.
        TcpStream::connect(addr)?;
        server.join().unwrap()?;
        outcome
    })?;
    let requests = requests.into_inner().unwrap();
    println!("entries={count} requests={requests:?}");
    if !requests.contains_key("PROPFIND") || requests.contains_key("GET") {
        return Err("expected a WebDAV listing without file downloads".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn propfind(path: &str, auth: &str, entries: Option<&str>) -> (String, bool) {
        let raw = format!(
            "PROPFIND {path} HTTP/1.1\r\nDEPTH: 1\r\nAuthorization: {auth}\r\nContent-Length: 1\r\n\r\nx"
        );
        let req = request(raw.as_bytes(), entries.is_none().then_some("Basic ok")).unwrap();
        let mut out = Vec::new();
        let interrupted = reply(&req, &mut out, entries).unwrap();
        (String::from_utf8(out).unwrap(), interrupted)
    }

    #[test]
    fn protected_folders_require_auth_and_interrupt_only_the_large_listing() {
        assert!(
            propfind("/large", "other", None)
                .0
                .contains("401 Unauthorized")
        );
        assert!(
            propfind("/denied/", "Basic ok", None)
                .0
                .contains("403 Forbidden")
        );
        assert!(
            propfind("/missing", "Basic ok", None)
                .0
                .contains("404 Not Found")
        );
        let (root, interrupted) = propfind("/", "Basic ok", None);
        assert!(!interrupted && root.ends_with(END));
        assert_eq!(root.matches("<D:response>").count(), 4);
        let (partial, interrupted) = propfind("/large/", "Basic ok", None);
        assert!(interrupted && partial.contains(START) && !partial.contains(END));
    }

    #[test]
    fn measurement_lists_metadata_and_escapes_an_item_href() {
        let one = listing(1);
        assert!(one.contains("/entry-000000.txt"));
        assert!(one.contains(METADATA));
        let (root, _) = propfind("/", "", Some(&one));
        assert!(root.contains(&one));
        let (item, _) = propfind("/a&b", "", Some(&one));
        assert!(item.contains("/a&amp;b") && !item.contains(&one));
    }
}
