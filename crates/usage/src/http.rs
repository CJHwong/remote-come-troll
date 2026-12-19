//! A plain HTTP/1.1 GET for one loopback endpoint. Ollama's local server sends
//! chunked bodies, so this decodes them. Nothing here needs TLS or redirects.
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// A balance reply is a few hundred bytes. The cap stops a wrong server from
/// filling memory.
const MAX_RESPONSE: u64 = 1 << 20;

#[derive(Debug, PartialEq)]
pub(crate) enum Fetch {
    /// Nothing listens on the port.
    Refused,
    Response {
        status: u16,
        body: Vec<u8>,
    },
}

pub(crate) fn get(addr: SocketAddr, path: &str, timeout: Duration) -> Result<Fetch, String> {
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(stream) => stream,
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => return Ok(Fetch::Refused),
        Err(e) => return Err(format!("connect to {addr}: {e}")),
    };
    let io = |e: std::io::Error| format!("{addr}{path}: {e}");
    stream.set_read_timeout(Some(timeout)).map_err(io)?;
    stream.set_write_timeout(Some(timeout)).map_err(io)?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).map_err(io)?;
    let mut raw = Vec::new();
    stream
        .take(MAX_RESPONSE)
        .read_to_end(&mut raw)
        .map_err(io)?;
    parse_response(&raw)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(crate) fn parse_response(raw: &[u8]) -> Result<Fetch, String> {
    let end = find(raw, b"\r\n\r\n").ok_or("the response has no header end")?;
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| "the response headers are not text")?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or("the response has no status code")?;
    let chunked = lines.any(|line| {
        let (name, value) = line.split_once(':').unwrap_or_default();
        name.eq_ignore_ascii_case("transfer-encoding")
            && value.trim().eq_ignore_ascii_case("chunked")
    });
    let body = &raw[end + 4..];
    let body = if chunked {
        decode_chunked(body)?
    } else {
        body.to_vec()
    };
    Ok(Fetch::Response { status, body })
}

fn decode_chunked(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        let line_end = find(rest, b"\r\n").ok_or("a chunk size line is cut off")?;
        let line =
            std::str::from_utf8(&rest[..line_end]).map_err(|_| "a chunk size is not text")?;
        let digits = line.split(';').next().unwrap_or_default().trim();
        let size =
            usize::from_str_radix(digits, 16).map_err(|_| format!("bad chunk size {line:?}"))?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(body);
        }
        body.extend_from_slice(rest.get(..size).ok_or("a chunk is cut off")?);
        rest = rest.get(size + 2..).ok_or("a chunk end is cut off")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, body: &str) -> Fetch {
        Fetch::Response {
            status,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn decodes_a_chunked_body() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n6;ext=1\r\n:true}\r\n0\r\n\r\n";
        assert_eq!(parse_response(raw), Ok(response(200, "{\"a\":true}")));
    }

    #[test]
    fn keeps_a_plain_body() {
        let raw = b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(parse_response(raw), Ok(response(401, "{}")));
    }

    #[test]
    fn reports_cut_off_responses() {
        assert!(parse_response(b"HTTP/1.1 200 OK\r\n").is_err());
        assert!(parse_response(b"garbage\r\n\r\n").is_err());
        let cut = b"HTTP/1.1 200 OK\r\ntransfer-encoding: CHUNKED\r\n\r\nff\r\nshort";
        assert_eq!(parse_response(cut), Err("a chunk is cut off".into()));
    }

    /// A freed port can be taken by a parallel test before the connect, which
    /// then gets a reset instead of a refusal. That race needs the same port
    /// within a millisecond, so a fresh port settles it. Holding the port with a
    /// socket that never listens does not work: macOS lets that connect time out.
    #[test]
    fn a_closed_port_is_refused_not_an_error() {
        let mut seen = Vec::new();
        for _ in 0..5 {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            drop(listener);
            match get(addr, "/", Duration::from_secs(2)) {
                Ok(Fetch::Refused) => return,
                other => seen.push(format!("{other:?}")),
            }
        }
        panic!("no closed port was refused: {seen:?}");
    }
}
