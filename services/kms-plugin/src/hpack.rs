//! HPACK (RFC 7541): the header compression HTTP/2 uses. The decoder takes every
//! representation a client may send: indexed fields, literals with and without
//! indexing, never-indexed literals, dynamic table size updates, and Huffman-coded
//! strings. The encoder writes only literals without indexing and without Huffman
//! coding, which every decoder accepts and which leaves the client's table alone.
//!
//! Part of the etcd KMS v2 plugin that keeps Kubernetes Secrets encrypted at rest [NFR-SEC-1].

use std::collections::VecDeque;

use crate::huffman;

/// A decoded header: name and value, as bytes.
pub type Header = (Vec<u8>, Vec<u8>);

/// The static table (RFC 7541, Appendix A), indices 1 to 61.
const STATIC: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

/// The largest header list a request may decode to, in bytes (name + value + 32 per
/// field, as HTTP/2 counts it). The KMS API sends a handful of short headers.
pub const MAX_HEADER_LIST: usize = 16 << 10;

/// An HPACK decoder: one per connection, fed every header block in order.
pub struct Decoder {
    table: VecDeque<Header>,
    size: usize,
    max: usize,
    /// The most the peer may set the table to: what this end's SETTINGS allow.
    limit: usize,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl Decoder {
    /// A decoder whose table may grow to `limit` bytes (SETTINGS_HEADER_TABLE_SIZE).
    pub fn new(limit: usize) -> Self {
        Self {
            table: VecDeque::new(),
            size: 0,
            max: limit,
            limit,
        }
    }

    /// Decode one complete header block.
    pub fn decode(&mut self, block: &[u8]) -> Result<Vec<Header>, &'static str> {
        let mut r = Reader { b: block, p: 0 };
        let mut out = Vec::new();
        let mut listed = 0usize;
        let mut fields_seen = false;
        while !r.done() {
            let first = r.peek()?;
            let header = if first & 0x80 != 0 {
                let index = r.int(7)?;
                self.entry(index)?
            } else if first & 0xc0 == 0x40 {
                let h = self.literal(&mut r, 6)?;
                self.insert(h.clone());
                h
            } else if first & 0xe0 == 0x20 {
                if fields_seen {
                    return Err("hpack: table size update after a field");
                }
                let size = r.int(5)?;
                if size > self.limit {
                    return Err("hpack: table size update over the limit");
                }
                self.max = size;
                self.evict();
                continue;
            } else {
                // 0000 (without indexing) or 0001 (never indexed): a 4-bit prefix.
                self.literal(&mut r, 4)?
            };
            fields_seen = true;
            listed += header.0.len() + header.1.len() + 32;
            if listed > MAX_HEADER_LIST {
                return Err("hpack: header list too large");
            }
            out.push(header);
        }
        Ok(out)
    }

    fn literal(&mut self, r: &mut Reader<'_>, prefix: u8) -> Result<Header, &'static str> {
        let index = r.int(prefix)?;
        let name = if index == 0 {
            r.string()?
        } else {
            self.entry(index)?.0
        };
        Ok((name, r.string()?))
    }

    fn entry(&self, index: usize) -> Result<Header, &'static str> {
        match index {
            0 => Err("hpack: index 0"),
            1..=61 => {
                let (n, v) = STATIC[index - 1];
                Ok((n.as_bytes().to_vec(), v.as_bytes().to_vec()))
            }
            _ => self
                .table
                .get(index - 62)
                .cloned()
                .ok_or("hpack: index beyond the table"),
        }
    }

    fn insert(&mut self, h: Header) {
        let size = h.0.len() + h.1.len() + 32;
        if size > self.max {
            // An entry larger than the table empties it and is not added.
            self.table.clear();
            self.size = 0;
            return;
        }
        self.table.push_front(h);
        self.size += size;
        self.evict();
    }

    fn evict(&mut self) {
        while self.size > self.max {
            match self.table.pop_back() {
                Some(old) => self.size -= old.0.len() + old.1.len() + 32,
                None => break,
            }
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl Reader<'_> {
    fn done(&self) -> bool {
        self.p >= self.b.len()
    }
    fn peek(&self) -> Result<u8, &'static str> {
        self.b.get(self.p).copied().ok_or("hpack: truncated")
    }
    fn byte(&mut self) -> Result<u8, &'static str> {
        let b = self.peek()?;
        self.p += 1;
        Ok(b)
    }

    /// An integer with an N-bit prefix (RFC 7541, 5.1), capped well below overflow.
    fn int(&mut self, prefix: u8) -> Result<usize, &'static str> {
        let mask = (1u16 << prefix) as u8 - 1;
        let mut value = (self.byte()? & mask) as usize;
        if value < mask as usize {
            return Ok(value);
        }
        let mut shift = 0u32;
        loop {
            let b = self.byte()?;
            value += ((b & 0x7f) as usize) << shift;
            if value > 1 << 24 {
                return Err("hpack: integer too large");
            }
            if b & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    fn string(&mut self) -> Result<Vec<u8>, &'static str> {
        let huffman = self.peek()? & 0x80 != 0;
        let len = self.int(7)?;
        let end = self
            .p
            .checked_add(len)
            .filter(|&e| e <= self.b.len())
            .ok_or("hpack: truncated string")?;
        let raw = &self.b[self.p..end];
        self.p = end;
        if huffman {
            huffman::decode(raw)
        } else {
            Ok(raw.to_vec())
        }
    }
}

/// Encode headers as literals without indexing and without Huffman coding.
pub fn encode(headers: &[(&str, &str)]) -> Vec<u8> {
    let mut o = Vec::new();
    for (name, value) in headers {
        o.push(0x00);
        put_string(&mut o, name.as_bytes());
        put_string(&mut o, value.as_bytes());
    }
    o
}

fn put_string(o: &mut Vec<u8>, s: &[u8]) {
    put_int(o, 0x00, 7, s.len());
    o.extend_from_slice(s);
}

/// An integer with an N-bit prefix, the prefix's other bits taken from `flags`.
pub fn put_int(o: &mut Vec<u8>, flags: u8, prefix: u8, mut value: usize) {
    let mask = ((1u16 << prefix) - 1) as usize;
    if value < mask {
        o.push(flags | value as u8);
        return;
    }
    o.push(flags | mask as u8);
    value -= mask;
    while value >= 0x80 {
        o.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    o.push(value as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn text(h: &[Header]) -> Vec<(String, String)> {
        h.iter()
            .map(|(n, v)| {
                (
                    String::from_utf8(n.clone()).unwrap(),
                    String::from_utf8(v.clone()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn the_rfc_request_examples_with_huffman_decode_in_sequence() {
        // RFC 7541, C.4: three requests on one connection, sharing the dynamic table.
        let mut d = Decoder::default();
        let first = d
            .decode(&hex("8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff"))
            .unwrap();
        assert_eq!(
            text(&first),
            [
                (":method".into(), "GET".into()),
                (":scheme".into(), "http".into()),
                (":path".into(), "/".into()),
                (":authority".into(), "www.example.com".into()),
            ]
        );
        let second = d.decode(&hex("8286 84be 5886 a8eb 1064 9cbf")).unwrap();
        assert_eq!(text(&second)[3].1, "www.example.com");
        assert_eq!(
            text(&second)[4],
            ("cache-control".into(), "no-cache".into())
        );
        let third = d
            .decode(&hex(
                "8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf",
            ))
            .unwrap();
        assert_eq!(text(&third)[1], (":scheme".into(), "https".into()));
        assert_eq!(text(&third)[2], (":path".into(), "/index.html".into()));
        assert_eq!(
            text(&third)[4],
            ("custom-key".into(), "custom-value".into())
        );
    }

    #[test]
    fn what_the_encoder_writes_decodes() {
        let block = encode(&[(":status", "200"), ("grpc-message", &"x".repeat(300))]);
        let decoded = Decoder::default().decode(&block).unwrap();
        assert_eq!(decoded[0], (b":status".to_vec(), b"200".to_vec()));
        assert_eq!(decoded[1].1.len(), 300);
    }

    #[test]
    fn malformed_blocks_are_refused() {
        let mut d = Decoder::default();
        assert!(d.decode(&[0x80]).is_err(), "index 0");
        assert!(d.decode(&[0xff, 0x00]).is_err(), "beyond the table");
        assert!(d.decode(&[0x00, 0x05, b'a']).is_err(), "truncated");
        assert!(
            d.decode(&[0x3f, 0xff, 0xff, 0xff, 0x7f]).is_err(),
            "huge update"
        );
        assert!(d.decode(&[0x82, 0x20]).is_err(), "update after a field");
    }
}
