//! The two calls made to Microsoft, each through the outbound broker. [RF-IAM-4]
//! [NFR-SEC-1]
//!
//! The gateway has no route out and speaks no TLS: it asks a broker on its own network,
//! which reaches [`HOST`] alone and checks its certificate. Both calls are short, and
//! an answer that is late or too long is a failed sign-in.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use super::token::HOST;

/// How long one call may take, all of it.
const DEADLINE: Duration = Duration::from_secs(10);
/// The longest answer read.
const MAX_ANSWER_BYTES: usize = 512 * 1024;

/// `GET path`: the answer's body.
pub fn get(via: &str, path: &str) -> Result<String, String> {
    call(via, &format!("GET {path} HTTP/1.1\r\n"), "")
}

/// `POST path` with form fields: the answer's body.
pub fn post(via: &str, path: &str, fields: &[(&str, &str)]) -> Result<String, String> {
    let form = fields
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let head = format!(
        "POST {path} HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\n\
         Content-Length: {}\r\n",
        form.len()
    );
    call(via, &head, &form)
}

/// Percent-encode everything but RFC 3986's unreserved characters.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Undo [`encode`], and `+` for a space; `None` when it is malformed.
pub fn decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'+' => b' ',
            b'%' => {
                let digit = |b: u8| char::from(b).to_digit(16);
                (digit(bytes.next()?)? * 16 + digit(bytes.next()?)?) as u8
            }
            b => b,
        });
    }
    String::from_utf8(out).ok()
}

fn call(via: &str, head: &str, body: &str) -> Result<String, String> {
    let started = Instant::now();
    let left = || {
        DEADLINE
            .checked_sub(started.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "Microsoft did not answer in time".to_string())
    };
    let fail = |e: std::io::Error| format!("the way to Microsoft failed: {e}");
    let address = via
        .to_socket_addrs()
        .map_err(fail)?
        .next()
        .ok_or("the way to Microsoft has no address")?;
    let mut stream = TcpStream::connect_timeout(&address, left()?).map_err(fail)?;
    stream.set_write_timeout(Some(left()?)).map_err(fail)?;
    let request = format!(
        "{head}Host: {HOST}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\n\
         Connection: close\r\n\r\n{body}"
    );
    stream.write_all(request.as_bytes()).map_err(fail)?;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    // Read to the end of the message, or of the connection, whichever comes first.
    let done = loop {
        if let Some(done) = read_answer(&answer, false)? {
            break Some(done);
        }
        stream.set_read_timeout(Some(left()?)).map_err(fail)?;
        match stream.read(&mut chunk).map_err(fail)? {
            0 => break read_answer(&answer, true)?,
            n => answer.extend_from_slice(&chunk[..n]),
        }
        if answer.len() > MAX_ANSWER_BYTES {
            return Err("Microsoft's answer is too long".into());
        }
    };
    let (status, body) = done.ok_or("Microsoft's answer was cut short")?;
    if status != 200 {
        // Microsoft names its refusals (AADSTS…): worth logging, and no secret.
        let code = crate::json::parse(&body)
            .ok()
            .and_then(|j| j.str_field("error_description").map(str::to_string))
            .unwrap_or_default();
        let code: String = code
            .chars()
            .take_while(|c| *c != ':')
            .filter(char::is_ascii_alphanumeric)
            .take(24)
            .collect();
        return Err(format!("Microsoft answered {status} {code}"));
    }
    Ok(body)
}

/// The status and body in `bytes`, once all of it is there; `closed` says no more will
/// come.
fn read_answer(bytes: &[u8], closed: bool) -> Result<Option<(u16, String)>, String> {
    let bad = || "Microsoft's answer does not read".to_string();
    let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(None);
    };
    let head = std::str::from_utf8(&bytes[..end]).map_err(|_| bad())?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .filter(|l| l.starts_with("HTTP/1."))
        .and_then(|l| l.split(' ').nth(1)?.parse().ok())
        .ok_or_else(bad)?;
    let header = |name: &str| {
        head.split("\r\n").skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    };
    let rest = &bytes[end + 4..];
    let body = if header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        match unchunk(rest)? {
            Some(body) => body,
            None => return Ok(None),
        }
    } else if let Some(length) = header("content-length") {
        let length: usize = length.parse().map_err(|_| bad())?;
        match rest.get(..length) {
            Some(body) => body.to_vec(),
            None => return Ok(None),
        }
    } else if closed {
        rest.to_vec()
    } else {
        return Ok(None);
    };
    String::from_utf8(body)
        .map(|body| Some((status, body)))
        .map_err(|_| bad())
}

fn unchunk(mut rest: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let bad = || "Microsoft's answer does not read".to_string();
    let mut out = Vec::new();
    loop {
        let Some(end) = rest.windows(2).position(|w| w == b"\r\n") else {
            return Ok(None);
        };
        let size = std::str::from_utf8(&rest[..end])
            .ok()
            .and_then(|l| usize::from_str_radix(l.split(';').next()?.trim(), 16).ok())
            .filter(|n| *n <= MAX_ANSWER_BYTES)
            .ok_or_else(bad)?;
        rest = &rest[end + 2..];
        if size == 0 {
            return Ok(Some(out));
        }
        if rest.len() < size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&rest[..size]);
        if &rest[size..size + 2] != b"\r\n" {
            return Err(bad());
        }
        rest = &rest[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_survives_a_url() {
        let secret = "a~B8+/ =&%é";
        assert_eq!(encode(secret), "a~B8%2B%2F%20%3D%26%25%C3%A9");
        assert_eq!(decode(&encode(secret)).as_deref(), Some(secret));
        for bad in ["%", "%4", "%zz", "%ff"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }

    #[test]
    fn an_answer_is_read_whole_or_not_at_all() {
        let whole = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nbody";
        assert_eq!(
            read_answer(whole, false).unwrap(),
            Some((200, "body".into()))
        );
        assert_eq!(read_answer(&whole[..whole.len() - 1], true).unwrap(), None);
        let chunked =
            b"HTTP/1.1 400 Bad\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n1;x\r\nd\r\n0\r\n\r\n";
        assert_eq!(
            read_answer(chunked, false).unwrap(),
            Some((400, "abcd".into()))
        );
        assert_eq!(read_answer(&chunked[..60], true).unwrap(), None);
        let open = b"HTTP/1.1 200 OK\r\n\r\nhi";
        assert_eq!(read_answer(open, false).unwrap(), None);
        assert_eq!(read_answer(open, true).unwrap(), Some((200, "hi".into())));
        assert!(read_answer(b"SSH-2.0\r\n\r\n", true).is_err());
        assert!(read_answer(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            true
        )
        .is_err());
    }
}
