//! A minimal HTTP/2 server (RFC 9113) for unary gRPC: what a Kubernetes API server's
//! KMS v2 client speaks over the plugin's Unix socket. One connection is served on one
//! thread; requests on it are answered in the order they complete.
//!
//! It handles what a gRPC client sends: the connection preface, SETTINGS (acknowledged,
//! and the peer's frame size and window honoured), PING, WINDOW_UPDATE, HEADERS with
//! CONTINUATION, padding and priority, DATA, RST_STREAM, PRIORITY and GOAWAY. Flow
//! control is honoured both ways: every DATA frame received is credited back at once,
//! and a response is sent only as far as the peer's connection and stream windows
//! allow, reading frames while it waits. Server push is never used.
//!
//! Bounds: a frame of at most 16 KiB (the default this end never raises), at most
//! [`MAX_STREAMS`] open streams, at most [`MAX_BODY`] bytes of request body and a
//! decoded header list of at most [`crate::hpack::MAX_HEADER_LIST`] bytes. A peer that
//! breaks the protocol or a bound is sent GOAWAY and the connection is closed.
//!
//! Part of the etcd KMS v2 plugin that keeps Kubernetes Secrets encrypted at rest [NFR-SEC-1].

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};

use crate::hpack::{self, Decoder, Header};

/// The client connection preface.
pub const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
/// The largest frame payload this end accepts.
pub const MAX_FRAME: usize = 16_384;
/// The most streams a peer may have open at once.
pub const MAX_STREAMS: u32 = 100;
/// The largest request body, in bytes. A KMS request carries a key seed or a
/// ciphertext under 1 kB; this is far above that.
pub const MAX_BODY: usize = 1 << 20;
/// The stream window this end advertises.
const WINDOW: u32 = 1 << 20;

const DATA: u8 = 0x0;
const HEADERS: u8 = 0x1;
const PRIORITY: u8 = 0x2;
const RST_STREAM: u8 = 0x3;
const SETTINGS: u8 = 0x4;
const PUSH_PROMISE: u8 = 0x5;
const PING: u8 = 0x6;
const GOAWAY: u8 = 0x7;
const WINDOW_UPDATE: u8 = 0x8;
const CONTINUATION: u8 = 0x9;

const END_STREAM: u8 = 0x1;
const ACK: u8 = 0x1;
const END_HEADERS: u8 = 0x4;
const PADDED: u8 = 0x8;
const PRIORITY_FLAG: u8 = 0x20;

const PROTOCOL_ERROR: u32 = 0x1;
const FLOW_CONTROL_ERROR: u32 = 0x3;
const FRAME_SIZE_ERROR: u32 = 0x6;
const REFUSED_STREAM: u32 = 0x7;
const ENHANCE_YOUR_CALM: u32 = 0xb;

/// gRPC status codes this server returns.
pub mod status {
    /// Success.
    pub const OK: u32 = 0;
    /// The request was malformed.
    pub const INVALID_ARGUMENT: u32 = 3;
    /// No such method.
    pub const UNIMPLEMENTED: u32 = 12;
    /// The handler failed.
    pub const INTERNAL: u32 = 13;
}

/// What answers a unary call: the method path and the request message (without the
/// gRPC length prefix), giving the response message or a gRPC status and message.
pub trait Handler {
    /// Answer one call.
    fn call(&self, path: &str, request: &[u8]) -> Result<Vec<u8>, (u32, String)>;
}

/// Why a connection ended.
#[derive(Debug)]
pub enum H2Error {
    /// The transport failed or closed.
    Io(std::io::Error),
    /// The peer broke the protocol; GOAWAY was sent.
    Protocol(&'static str),
}

impl std::fmt::Display for H2Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "connection: {e}"),
            Self::Protocol(m) => write!(f, "protocol: {m}"),
        }
    }
}
impl std::error::Error for H2Error {}

impl From<std::io::Error> for H2Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Default)]
struct Stream {
    block: Vec<u8>,
    headers: Option<Vec<Header>>,
    body: Vec<u8>,
    ended: bool,
}

struct Frame {
    kind: u8,
    flags: u8,
    stream: u32,
    payload: Vec<u8>,
}

/// One HTTP/2 connection, server side.
pub struct Connection<S: Read + Write> {
    io: S,
    decoder: Decoder,
    streams: HashMap<u32, Stream>,
    ready: VecDeque<u32>,
    /// The stream whose header block CONTINUATION frames are extending.
    continuing: Option<u32>,
    last_stream: u32,
    peer_frame: usize,
    peer_window: i64,
    conn_window: i64,
    send_windows: HashMap<u32, i64>,
    closed: bool,
}

/// Serve one connection until the peer closes it or breaks the protocol.
pub fn serve<S: Read + Write>(io: S, handler: &dyn Handler) -> Result<(), H2Error> {
    let mut c = Connection {
        io,
        decoder: Decoder::default(),
        streams: HashMap::new(),
        ready: VecDeque::new(),
        continuing: None,
        last_stream: 0,
        peer_frame: MAX_FRAME,
        peer_window: 65_535,
        conn_window: 65_535,
        send_windows: HashMap::new(),
        closed: false,
    };
    c.run(handler)
}

impl<S: Read + Write> Connection<S> {
    fn run(&mut self, handler: &dyn Handler) -> Result<(), H2Error> {
        let mut preface = [0u8; 24];
        self.io.read_exact(&mut preface)?;
        if preface != PREFACE {
            return Err(H2Error::Protocol("not an HTTP/2 connection preface"));
        }
        // Our settings: a larger stream window and a stream limit; no push.
        let mut s = Vec::new();
        for (id, value) in [(0x2u16, 0u32), (0x3, MAX_STREAMS), (0x4, WINDOW)] {
            s.extend_from_slice(&id.to_be_bytes());
            s.extend_from_slice(&value.to_be_bytes());
        }
        self.write_frame(SETTINGS, 0, 0, &s)?;
        loop {
            if self.closed {
                return Ok(());
            }
            let frame = match self.read_frame() {
                Ok(Some(f)) => f,
                Ok(None) => return Ok(()),
                Err(e) => return Err(e),
            };
            self.handle(frame)?;
            while let Some(id) = self.ready.pop_front() {
                self.respond(id, handler)?;
            }
        }
    }

    fn read_frame(&mut self) -> Result<Option<Frame>, H2Error> {
        let mut h = [0u8; 9];
        match self.io.read_exact(&mut h) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let len = (usize::from(h[0]) << 16) | (usize::from(h[1]) << 8) | usize::from(h[2]);
        if len > MAX_FRAME {
            return self.fail(FRAME_SIZE_ERROR, "a frame larger than 16 KiB");
        }
        let mut payload = vec![0u8; len];
        self.io.read_exact(&mut payload)?;
        Ok(Some(Frame {
            kind: h[3],
            flags: h[4],
            stream: u32::from_be_bytes([h[5], h[6], h[7], h[8]]) & 0x7fff_ffff,
            payload,
        }))
    }

    fn write_frame(
        &mut self,
        kind: u8,
        flags: u8,
        stream: u32,
        payload: &[u8],
    ) -> Result<(), H2Error> {
        let len = payload.len();
        let mut h = vec![(len >> 16) as u8, (len >> 8) as u8, len as u8, kind, flags];
        h.extend_from_slice(&stream.to_be_bytes());
        self.io.write_all(&h)?;
        self.io.write_all(payload)?;
        self.io.flush()?;
        Ok(())
    }

    /// Send GOAWAY with `code` and end the connection.
    fn fail<T>(&mut self, code: u32, why: &'static str) -> Result<T, H2Error> {
        let mut p = self.last_stream.to_be_bytes().to_vec();
        p.extend_from_slice(&code.to_be_bytes());
        let _ = self.write_frame(GOAWAY, 0, 0, &p);
        Err(H2Error::Protocol(why))
    }

    fn handle(&mut self, f: Frame) -> Result<(), H2Error> {
        if let Some(id) = self.continuing {
            if f.kind != CONTINUATION || f.stream != id {
                return self.fail(PROTOCOL_ERROR, "a header block was interrupted");
            }
        }
        match f.kind {
            SETTINGS => self.settings(f),
            PING => {
                if f.payload.len() != 8 {
                    return self.fail(FRAME_SIZE_ERROR, "a PING that is not 8 bytes");
                }
                if f.flags & ACK == 0 {
                    self.write_frame(PING, ACK, 0, &f.payload)?;
                }
                Ok(())
            }
            WINDOW_UPDATE => {
                if f.payload.len() != 4 {
                    return self.fail(FRAME_SIZE_ERROR, "a WINDOW_UPDATE that is not 4 bytes");
                }
                let inc = i64::from(
                    u32::from_be_bytes([f.payload[0], f.payload[1], f.payload[2], f.payload[3]])
                        & 0x7fff_ffff,
                );
                if inc == 0 {
                    return self.fail(PROTOCOL_ERROR, "a zero WINDOW_UPDATE");
                }
                let window = if f.stream == 0 {
                    &mut self.conn_window
                } else {
                    match self.send_windows.get_mut(&f.stream) {
                        Some(w) => w,
                        None => return Ok(()),
                    }
                };
                *window += inc;
                if *window > i64::from(i32::MAX) {
                    return self.fail(FLOW_CONTROL_ERROR, "a window beyond 2^31-1");
                }
                Ok(())
            }
            HEADERS => self.headers(f),
            CONTINUATION => {
                if self.continuing != Some(f.stream) {
                    return self.fail(PROTOCOL_ERROR, "a CONTINUATION with no header block");
                }
                self.extend_block(f.stream, &f.payload, f.flags)
            }
            DATA => self.data(f),
            RST_STREAM => {
                self.streams.remove(&f.stream);
                self.send_windows.remove(&f.stream);
                Ok(())
            }
            PRIORITY => Ok(()),
            GOAWAY => {
                self.closed = true;
                Ok(())
            }
            PUSH_PROMISE => self.fail(PROTOCOL_ERROR, "a client sent PUSH_PROMISE"),
            // Unknown frame types are ignored (RFC 9113, 4.1).
            _ => Ok(()),
        }
    }

    fn settings(&mut self, f: Frame) -> Result<(), H2Error> {
        if f.stream != 0 {
            return self.fail(PROTOCOL_ERROR, "SETTINGS on a stream");
        }
        if f.flags & ACK != 0 {
            return Ok(());
        }
        if f.payload.len() % 6 != 0 {
            return self.fail(FRAME_SIZE_ERROR, "a SETTINGS frame of the wrong length");
        }
        for s in f.payload.chunks(6) {
            let id = u16::from_be_bytes([s[0], s[1]]);
            let value = u32::from_be_bytes([s[2], s[3], s[4], s[5]]);
            match id {
                0x4 => {
                    if value > i32::MAX as u32 {
                        return self.fail(FLOW_CONTROL_ERROR, "an initial window beyond 2^31-1");
                    }
                    // A change applies to every open stream's window (6.9.2).
                    let delta = i64::from(value) - self.peer_window;
                    self.peer_window = i64::from(value);
                    for w in self.send_windows.values_mut() {
                        *w += delta;
                    }
                }
                0x5 => {
                    if !(16_384..=16_777_215).contains(&value) {
                        return self.fail(PROTOCOL_ERROR, "a max frame size out of range");
                    }
                    self.peer_frame = value as usize;
                }
                _ => {}
            }
        }
        self.write_frame(SETTINGS, ACK, 0, &[])
    }

    fn headers(&mut self, f: Frame) -> Result<(), H2Error> {
        let id = f.stream;
        if id == 0 || id % 2 == 0 {
            return self.fail(PROTOCOL_ERROR, "HEADERS on an even or zero stream");
        }
        let mut p = &f.payload[..];
        let mut pad = 0usize;
        if f.flags & PADDED != 0 {
            let (&n, rest) = p.split_first().ok_or(H2Error::Protocol("truncated"))?;
            pad = usize::from(n);
            p = rest;
        }
        if f.flags & PRIORITY_FLAG != 0 {
            if p.len() < 5 {
                return self.fail(FRAME_SIZE_ERROR, "a truncated priority");
            }
            p = &p[5..];
        }
        if pad > p.len() {
            return self.fail(PROTOCOL_ERROR, "padding longer than the frame");
        }
        let fragment = p[..p.len() - pad].to_vec();
        if !self.streams.contains_key(&id) {
            if id <= self.last_stream {
                return self.fail(PROTOCOL_ERROR, "a stream id that went backwards");
            }
            // More than advertised is a protocol error; refusing one stream alone
            // would leave its header block undecoded and the HPACK state behind.
            if self.streams.len() >= MAX_STREAMS as usize {
                return self.fail(REFUSED_STREAM, "more streams than SETTINGS allow");
            }
            self.last_stream = id;
            self.streams.insert(id, Stream::default());
            self.send_windows.insert(id, self.peer_window);
        }
        if f.flags & END_STREAM != 0 {
            if let Some(s) = self.streams.get_mut(&id) {
                s.ended = true;
            }
        }
        self.extend_block(id, &fragment, f.flags)
    }

    fn extend_block(&mut self, id: u32, fragment: &[u8], flags: u8) -> Result<(), H2Error> {
        let Some(s) = self.streams.get_mut(&id) else {
            return Ok(());
        };
        s.block.extend_from_slice(fragment);
        if s.block.len() > hpack::MAX_HEADER_LIST {
            return self.fail(ENHANCE_YOUR_CALM, "a header block too large");
        }
        if flags & END_HEADERS == 0 {
            self.continuing = Some(id);
            return Ok(());
        }
        self.continuing = None;
        let block = std::mem::take(&mut s.block);
        let decoded = match self.decoder.decode(&block) {
            Ok(h) => h,
            Err(why) => return self.fail(0x9, why), // COMPRESSION_ERROR
        };
        let s = self.streams.get_mut(&id).expect("present");
        // A second block on a stream is its trailers; a request has none to keep.
        if s.headers.is_none() {
            s.headers = Some(decoded);
        }
        if s.ended {
            self.ready.push_back(id);
        }
        Ok(())
    }

    fn data(&mut self, f: Frame) -> Result<(), H2Error> {
        let id = f.stream;
        if id == 0 {
            return self.fail(PROTOCOL_ERROR, "DATA on stream 0");
        }
        let len = f.payload.len();
        let mut p = &f.payload[..];
        if f.flags & PADDED != 0 {
            let (&n, rest) = p.split_first().ok_or(H2Error::Protocol("truncated"))?;
            if usize::from(n) > rest.len() {
                return self.fail(PROTOCOL_ERROR, "padding longer than the frame");
            }
            p = &rest[..rest.len() - usize::from(n)];
        }
        // Credit the whole frame back at once, connection and stream.
        if len > 0 {
            let inc = (len as u32).to_be_bytes();
            self.write_frame(WINDOW_UPDATE, 0, 0, &inc)?;
            if self.streams.contains_key(&id) && f.flags & END_STREAM == 0 {
                self.write_frame(WINDOW_UPDATE, 0, id, &inc)?;
            }
        }
        let Some(s) = self.streams.get_mut(&id) else {
            return Ok(());
        };
        if s.headers.is_none() || s.ended {
            return self.fail(PROTOCOL_ERROR, "DATA before headers or after the end");
        }
        if s.body.len() + p.len() > MAX_BODY {
            return self.fail(ENHANCE_YOUR_CALM, "a request body too large");
        }
        s.body.extend_from_slice(p);
        if f.flags & END_STREAM != 0 {
            s.ended = true;
            self.ready.push_back(id);
        }
        Ok(())
    }

    fn respond(&mut self, id: u32, handler: &dyn Handler) -> Result<(), H2Error> {
        let Some(s) = self.streams.remove(&id) else {
            return Ok(());
        };
        let headers = s.headers.unwrap_or_default();
        let get = |name: &str| {
            headers
                .iter()
                .find(|(n, _)| n == name.as_bytes())
                .map(|(_, v)| String::from_utf8_lossy(v).into_owned())
        };
        let result = match (get(":method").as_deref(), get(":path"), get("content-type")) {
            (Some("POST"), Some(path), Some(ct)) if ct.starts_with("application/grpc") => {
                match unframe(&s.body) {
                    Ok(message) => handler.call(&path, message),
                    Err(e) => Err(e),
                }
            }
            _ => Err((status::INVALID_ARGUMENT, "not a gRPC request".to_string())),
        };
        match result {
            Ok(message) => {
                let head =
                    hpack::encode(&[(":status", "200"), ("content-type", "application/grpc")]);
                self.write_frame(HEADERS, END_HEADERS, id, &head)?;
                let mut body = Vec::with_capacity(message.len() + 5);
                body.push(0);
                body.extend_from_slice(&(message.len() as u32).to_be_bytes());
                body.extend_from_slice(&message);
                self.send_data(id, &body)?;
                let trailers = hpack::encode(&[("grpc-status", "0")]);
                self.write_frame(HEADERS, END_HEADERS | END_STREAM, id, &trailers)?;
            }
            Err((code, message)) => {
                // Trailers-only: the status in the one header block.
                let code = code.to_string();
                let message = percent_encode(&message);
                let block = hpack::encode(&[
                    (":status", "200"),
                    ("content-type", "application/grpc"),
                    ("grpc-status", &code),
                    ("grpc-message", &message),
                ]);
                self.write_frame(HEADERS, END_HEADERS | END_STREAM, id, &block)?;
            }
        }
        self.send_windows.remove(&id);
        Ok(())
    }

    /// Send `body` as DATA frames, as far as the peer's windows allow, reading frames
    /// (WINDOW_UPDATE among them) while they are closed.
    fn send_data(&mut self, id: u32, mut body: &[u8]) -> Result<(), H2Error> {
        while !body.is_empty() {
            let stream_window = *self.send_windows.get(&id).unwrap_or(&0);
            let allowed = self
                .conn_window
                .min(stream_window)
                .min(self.peer_frame as i64)
                .min(body.len() as i64);
            if allowed <= 0 {
                match self.read_frame()? {
                    Some(f) => self.handle(f)?,
                    None => return Err(H2Error::Protocol("the peer closed mid-response")),
                }
                if self.closed || !self.send_windows.contains_key(&id) {
                    return Ok(());
                }
                continue;
            }
            let n = allowed as usize;
            self.write_frame(DATA, 0, id, &body[..n])?;
            self.conn_window -= allowed;
            if let Some(w) = self.send_windows.get_mut(&id) {
                *w -= allowed;
            }
            body = &body[n..];
        }
        Ok(())
    }
}

/// The one message of a unary gRPC request body: a zero compression flag, a 4-byte
/// big-endian length, and exactly that many bytes.
fn unframe(body: &[u8]) -> Result<&[u8], (u32, String)> {
    if body.len() < 5 {
        return Err((status::INVALID_ARGUMENT, "a truncated gRPC message".into()));
    }
    if body[0] != 0 {
        return Err((
            status::UNIMPLEMENTED,
            "compressed messages are not accepted".into(),
        ));
    }
    let len = u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize;
    if body.len() != 5 + len {
        return Err((
            status::INVALID_ARGUMENT,
            "a gRPC body that is not exactly one message".into(),
        ));
    }
    Ok(&body[5..])
}

/// grpc-message is percent-encoded outside printable ASCII, and `%` itself.
fn percent_encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if (0x20..0x7f).contains(&b) && b != b'%' {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}
