//! The KMS v2 plugin over its own HTTP/2 transport, driven by a hand-written client
//! that does what a gRPC client may: Huffman-coded headers split over CONTINUATION
//! frames, padded DATA in pieces, PING, and a tiny window that makes the server wait
//! for WINDOW_UPDATE. Status, Encrypt and Decrypt answer as the KMS v2 API requires;
//! a decrypt under another key, or of a changed ciphertext, is refused; the keys are
//! made once and reopen under the passphrase. [VLD-ANB-MIDGARD-0018] [NFR-SEC-1]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

use attest::keystore::test_support::test_passphrase;
use attest::RootWrap;
use mg_kms_plugin::h2::{self, PREFACE};
use mg_kms_plugin::hpack::{put_int, Decoder};
use mg_kms_plugin::huffman::CODES;
use mg_kms_plugin::plugin::method;
use mg_kms_plugin::proto::{fields, DecryptRequest, EncryptRequest, Value};
use mg_kms_plugin::Plugin;

fn scratch(tag: &str) -> PathBuf {
    let uniq = Box::into_raw(Box::new(0u8)) as usize;
    std::env::temp_dir().join(format!("mg-kms-plugin-{tag}-{}-{uniq}", std::process::id()))
}

/// A Huffman-coded HPACK string.
fn huffman_string(s: &str) -> Vec<u8> {
    let mut bits: u64 = 0;
    let mut n = 0u32;
    let mut out = Vec::new();
    for &b in s.as_bytes() {
        let (code, len) = CODES[b as usize];
        bits = (bits << len) | u64::from(code);
        n += u32::from(len);
        while n >= 8 {
            out.push((bits >> (n - 8)) as u8);
            n -= 8;
            bits &= (1u64 << n) - 1;
        }
    }
    if n > 0 {
        out.push(((bits << (8 - n)) as u8) | ((1u8 << (8 - n)) - 1));
    }
    let mut o = Vec::new();
    put_int(&mut o, 0x80, 7, out.len());
    o.extend_from_slice(&out);
    o
}

/// A request header block as a gRPC client might write it: indexed :method POST and
/// :scheme http, literal-with-indexing Huffman fields for the rest.
fn request_block(path: &str) -> Vec<u8> {
    let mut b = vec![0x83, 0x86];
    for (name_index, value) in [(4usize, path), (1, "localhost")] {
        put_int(&mut b, 0x40, 6, name_index);
        b.extend_from_slice(&huffman_string(value));
    }
    for (name, value) in [("content-type", "application/grpc"), ("te", "trailers")] {
        b.push(0x40);
        b.extend_from_slice(&huffman_string(name));
        b.extend_from_slice(&huffman_string(value));
    }
    b
}

struct Client {
    s: TcpStream,
    decoder: Decoder,
}

struct Reply {
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
    /// The one gRPC message.
    fn message(&self) -> &[u8] {
        assert_eq!(self.get("grpc-status"), Some("0"), "{:?}", self.headers);
        assert_eq!(self.body[0], 0);
        let len = u32::from_be_bytes(self.body[1..5].try_into().unwrap()) as usize;
        assert_eq!(self.body.len(), 5 + len);
        &self.body[5..]
    }
}

impl Client {
    /// Connect, with an initial stream window of `window` bytes.
    fn connect(addr: std::net::SocketAddr, window: u32) -> Self {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(PREFACE).unwrap();
        let mut settings = vec![0x00, 0x04];
        settings.extend_from_slice(&window.to_be_bytes());
        let mut c = Self {
            s,
            decoder: Decoder::default(),
        };
        c.frame(0x4, 0, 0, &settings);
        c
    }

    fn frame(&mut self, kind: u8, flags: u8, stream: u32, payload: &[u8]) {
        let len = payload.len();
        let mut h = vec![(len >> 16) as u8, (len >> 8) as u8, len as u8, kind, flags];
        h.extend_from_slice(&stream.to_be_bytes());
        self.s.write_all(&h).unwrap();
        self.s.write_all(payload).unwrap();
    }

    fn read(&mut self) -> (u8, u8, u32, Vec<u8>) {
        let mut h = [0u8; 9];
        self.s.read_exact(&mut h).unwrap();
        let len = (usize::from(h[0]) << 16) | (usize::from(h[1]) << 8) | usize::from(h[2]);
        let mut p = vec![0u8; len];
        self.s.read_exact(&mut p).unwrap();
        let stream = u32::from_be_bytes([h[5], h[6], h[7], h[8]]) & 0x7fff_ffff;
        (h[3], h[4], stream, p)
    }

    /// One unary call on `stream`, the header block split in two and the body sent in
    /// padded pieces. Grants window `grant` bytes at a time while the reply is read.
    fn call(&mut self, stream: u32, path: &str, message: &[u8], grant: u32) -> Reply {
        // A PING first: the server answers it while it reads the request.
        self.frame(0x6, 0, 0, b"pingpong");
        let block = request_block(path);
        let (a, b) = block.split_at(block.len() / 2);
        self.frame(0x1, 0, stream, a); // HEADERS, no END_HEADERS
        self.frame(0x9, 0x4, stream, b); // CONTINUATION, END_HEADERS
        let mut body = vec![0u8];
        body.extend_from_slice(&(message.len() as u32).to_be_bytes());
        body.extend_from_slice(message);
        let pieces: Vec<&[u8]> = body.chunks(7).collect();
        for (i, piece) in pieces.iter().enumerate() {
            let mut p = vec![3u8];
            p.extend_from_slice(piece);
            p.extend_from_slice(&[0, 0, 0]);
            let end = if i + 1 == pieces.len() { 0x1 } else { 0 };
            self.frame(0x0, 0x8 | end, stream, &p); // DATA, PADDED
        }

        let mut reply = Reply {
            headers: Vec::new(),
            body: Vec::new(),
        };
        let mut pinged = false;
        loop {
            let (kind, flags, id, payload) = self.read();
            match kind {
                0x1 => {
                    for (n, v) in self.decoder.decode(&payload).unwrap() {
                        reply
                            .headers
                            .push((String::from_utf8(n).unwrap(), String::from_utf8(v).unwrap()));
                    }
                    if flags & 0x1 != 0 {
                        assert!(pinged, "the PING was answered");
                        return reply;
                    }
                }
                0x0 => {
                    assert_eq!(id, stream);
                    assert!(payload.len() <= grant as usize, "the window was honoured");
                    reply.body.extend_from_slice(&payload);
                    let inc = grant.to_be_bytes();
                    self.frame(0x8, 0, 0, &inc);
                    self.frame(0x8, 0, stream, &inc);
                }
                0x6 => {
                    assert_eq!(flags, 0x1);
                    assert_eq!(payload, b"pingpong");
                    pinged = true;
                }
                0x4 if flags & 0x1 == 0 => self.frame(0x4, 0x1, 0, &[]),
                _ => {}
            }
        }
    }
}

fn serve(plugin: Plugin) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let _ = h2::serve(conn.unwrap(), &plugin);
        }
    });
    addr
}

fn string_field(message: &[u8], n: u64) -> String {
    fields(message)
        .unwrap()
        .into_iter()
        .find_map(|(f, v)| match (f, v) {
            (f, Value::Bytes(b)) if f == n => Some(String::from_utf8(b.to_vec()).unwrap()),
            _ => None,
        })
        .unwrap_or_default()
}

fn bytes_field(message: &[u8], n: u64) -> Vec<u8> {
    fields(message)
        .unwrap()
        .into_iter()
        .find_map(|(f, v)| match (f, v) {
            (f, Value::Bytes(b)) if f == n => Some(b.to_vec()),
            _ => None,
        })
        .unwrap_or_default()
}

#[test]
fn status_encrypt_and_decrypt_answer_as_the_kms_v2_api_requires() {
    let plugin = Plugin::from_kek(&[7u8; 32], "midgard-test");
    let addr = serve(plugin);
    // A window of 16 bytes: every response is sent in pieces, waiting for credit.
    let mut c = Client::connect(addr, 16);

    let status = c.call(1, method::STATUS, &[], 16);
    let m = status.message();
    assert_eq!(string_field(m, 1), "v2");
    assert_eq!(string_field(m, 2), "ok");
    assert_eq!(string_field(m, 3), "midgard-test");
    assert_eq!(status.get(":status"), Some("200"));
    assert_eq!(status.get("content-type"), Some("application/grpc"));

    let seed = [0x42u8; 32];
    let enc = c.call(
        3,
        method::ENCRYPT,
        &EncryptRequest {
            plaintext: seed.to_vec(),
            uid: "req-1".into(),
        }
        .encode(),
        16,
    );
    let ciphertext = bytes_field(enc.message(), 1);
    assert_eq!(string_field(enc.message(), 2), "midgard-test");
    assert!(ciphertext.len() < 1024, "under the API's 1 kB");
    assert!(!ciphertext.windows(32).any(|w| w == seed));

    let dec = c.call(
        5,
        method::DECRYPT,
        &DecryptRequest {
            ciphertext: ciphertext.clone(),
            uid: "req-2".into(),
            key_id: "midgard-test".into(),
        }
        .encode(),
        16,
    );
    assert_eq!(bytes_field(dec.message(), 1), seed);

    // Another key id, a changed byte, an unknown method: a gRPC error, not a panic,
    // and the connection serves on.
    for (stream, key_id, ct) in [
        (7, "midgard-other", ciphertext.clone()),
        (9, "midgard-test", {
            let mut t = ciphertext.clone();
            *t.last_mut().unwrap() ^= 1;
            t
        }),
    ] {
        let r = c.call(
            stream,
            method::DECRYPT,
            &DecryptRequest {
                ciphertext: ct,
                uid: String::new(),
                key_id: key_id.into(),
            }
            .encode(),
            16,
        );
        assert_eq!(r.get("grpc-status"), Some("3"), "{:?}", r.headers);
        assert!(r.body.is_empty());
    }
    let r = c.call(11, "/v2.KeyManagementService/Nope", &[], 16);
    assert_eq!(r.get("grpc-status"), Some("12"));
    let again = c.call(13, method::STATUS, &[], 1 << 16);
    assert_eq!(string_field(again.message(), 2), "ok");
}

#[test]
fn a_peer_that_breaks_the_protocol_is_sent_goaway() {
    let addr = serve(Plugin::from_kek(&[1u8; 32], "k"));
    // Not a preface.
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(&[b'x'; 24]).unwrap();
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);

    // A frame header announcing more than 16 KiB: refused before its payload is read.
    let mut c = Client::connect(addr, 65_535);
    c.s.write_all(&[0x00, 0x4e, 0x20, 0x0, 0x0, 0, 0, 0, 1])
        .unwrap();
    loop {
        let (kind, _, _, payload) = c.read();
        if kind == 0x7 {
            assert_eq!(u32::from_be_bytes(payload[4..8].try_into().unwrap()), 0x6);
            break;
        }
    }
}

#[test]
fn the_keys_are_made_once_and_reopen_under_the_passphrase() {
    let dir = scratch("keys");
    let passphrase = test_passphrase();
    let wrap = RootWrap::Passphrase(&passphrase);
    let key_id = Plugin::init(&dir, &wrap).unwrap();
    assert!(
        key_id.starts_with("midgard-") && key_id.len() == 40,
        "{key_id}"
    );
    assert!(Plugin::init(&dir, &wrap).is_err(), "made once");

    let plugin = Plugin::open(&dir, &wrap).unwrap();
    assert_eq!(plugin.key_id(), key_id);
    assert!(plugin.healthy());
    let (ct, under) = plugin.encrypt(b"seed").unwrap();
    assert_eq!(under, key_id);
    // Reopened, the same key decrypts what it made.
    let reopened = Plugin::open(&dir, &wrap).unwrap();
    assert_eq!(reopened.decrypt(&key_id, &ct).unwrap(), b"seed");

    // The sealed KEK, changed, does not open.
    let kek = dir.join("kek.sealed");
    let mut sealed = std::fs::read(&kek).unwrap();
    let n = sealed.len();
    sealed[n - 3] ^= 1;
    std::fs::write(&kek, &sealed).unwrap();
    assert!(Plugin::open(&dir, &wrap).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A KEK is rotated as a cluster of control-plane nodes must rotate it: the new key
/// decrypts on every node before it encrypts on any, a running plugin takes each step at
/// its next Status call, nothing encrypted before is lost until the old key is retired,
/// and a retired key can be put back. [VLD-ANB-MIDGARD-0018] [NFR-SEC-1]
#[test]
fn a_kek_is_rotated_across_nodes_without_losing_what_the_old_one_encrypted() {
    let passphrase = test_passphrase();
    let wrap = RootWrap::Passphrase(&passphrase);
    let (a, b) = (scratch("node-a"), scratch("node-b"));
    let old = Plugin::init(&a, &wrap).unwrap();
    copy(&a, &b);
    let node_a = Plugin::open(&a, &wrap).unwrap();
    let node_b = Plugin::open(&b, &wrap).unwrap();
    let (before, _) = node_a.encrypt(b"before").unwrap();

    let new = Plugin::add_key(&a, &wrap).unwrap();
    assert_ne!(new, old);
    copy(&a, &b);
    for node in [&node_a, &node_b] {
        assert!(node.reload().unwrap());
        assert!(!node.reload().unwrap(), "unchanged");
        assert_eq!(node.key_id(), old, "adding a key does not use it");
        assert_eq!(node.key_ids().len(), 2);
    }

    // Node A moves first. What it writes is already readable on B, and the reverse.
    Plugin::use_key(&a, &wrap, &new).unwrap();
    Plugin::use_key(&a, &wrap, &new).unwrap();
    assert!(node_a.reload().unwrap());
    let (after, under) = node_a.encrypt(b"after").unwrap();
    assert_eq!(under, new);
    assert_eq!(node_b.decrypt(&new, &after).unwrap(), b"after");
    let (late, under) = node_b.encrypt(b"late").unwrap();
    assert_eq!(under, old);
    assert_eq!(node_a.decrypt(&old, &late).unwrap(), b"late");
    assert!(node_a.decrypt(&new, &late).is_err(), "bound to its key id");
    // A restart finds the same keys.
    let restarted = Plugin::open(&a, &wrap).unwrap();
    assert_eq!(restarted.key_id(), new);
    assert_eq!(restarted.decrypt(&old, &before).unwrap(), b"before");

    assert!(Plugin::retire_key(&a, &new).is_err(), "it encrypts");
    assert!(Plugin::retire_key(&a, "../kek").is_err());
    let moved = Plugin::retire_key(&a, &old).unwrap();
    assert!(node_a.reload().unwrap());
    assert!(node_a.decrypt(&old, &before).is_err());
    assert_eq!(node_a.decrypt(&new, &after).unwrap(), b"after");
    // Retired too soon: putting the file back is enough.
    let back = a.join("keks").join(moved.file_name().unwrap());
    std::fs::rename(&moved, &back).unwrap();
    assert!(node_a.reload().unwrap());
    assert_eq!(node_a.decrypt(&old, &before).unwrap(), b"before");

    // A key file that is not the key it says, or does not unseal, changes nothing.
    std::fs::write(&back, b"not a sealed key").unwrap();
    assert!(node_a.reload().is_err());
    assert_eq!(node_a.decrypt(&old, &before).unwrap(), b"before");
    assert!(Plugin::open(&a, &wrap).is_err(), "a start fails closed");
    for dir in [a, b] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Bring node `to`'s directory up to date with `from`, as an operator copying it does.
fn copy(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let dest = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy(&path, &dest);
        } else {
            std::fs::copy(&path, &dest).unwrap();
        }
    }
}

/// A running plugin changes keys at a Status call, over the wire. [VLD-ANB-MIDGARD-0018]
#[test]
fn status_reports_a_new_key_without_a_restart() {
    let passphrase = test_passphrase();
    let wrap = RootWrap::Passphrase(&passphrase);
    let dir = scratch("status");
    let old = Plugin::init(&dir, &wrap).unwrap();
    let addr = serve(Plugin::open(&dir, &wrap).unwrap());
    let mut c = Client::connect(addr, 65_535);
    let id = |r: &Reply| string_field(r.message(), 3);
    assert_eq!(id(&c.call(1, method::STATUS, &[], 1 << 16)), old);
    let new = Plugin::add_key(&dir, &wrap).unwrap();
    assert_eq!(id(&c.call(3, method::STATUS, &[], 1 << 16)), old);
    Plugin::use_key(&dir, &wrap, &new).unwrap();
    let status = c.call(5, method::STATUS, &[], 1 << 16);
    assert_eq!(id(&status), new);
    assert_eq!(string_field(status.message(), 2), "ok");
    let _ = std::fs::remove_dir_all(&dir);
}
