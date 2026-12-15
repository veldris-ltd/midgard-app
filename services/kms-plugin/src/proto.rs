//! The KMS v2 messages (`k8s.io/kms/apis/v2/api.proto`, package `v2`), encoded and
//! decoded by hand: proto3 wire format, only the fields the API defines. Unknown
//! fields are skipped, as proto3 requires; a malformed message is refused.
//!
//! Part of the etcd KMS v2 plugin that keeps Kubernetes Secrets encrypted at rest [NFR-SEC-1].

/// `StatusResponse { string version = 1; string healthz = 2; string key_id = 3; }`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusResponse {
    /// The API version: `v2`.
    pub version: String,
    /// `ok` when healthy; anything else fails the API server's healthz.
    pub healthz: String,
    /// The id of the key Encrypt uses now.
    pub key_id: String,
}

/// `EncryptRequest { bytes plaintext = 1; string uid = 2; }`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EncryptRequest {
    /// What to encrypt: the API server's data-encryption-key seed.
    pub plaintext: Vec<u8>,
    /// The request's id, for logs.
    pub uid: String,
}

/// `EncryptResponse { bytes ciphertext = 1; string key_id = 2; map<string, bytes>
/// annotations = 3; }`. This plugin sets no annotations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptResponse {
    /// The ciphertext: under 1 kB.
    pub ciphertext: Vec<u8>,
    /// The key it was made under: under 1 kB.
    pub key_id: String,
}

/// `DecryptRequest { bytes ciphertext = 1; string uid = 2; string key_id = 3;
/// map<string, bytes> annotations = 4; }`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecryptRequest {
    /// What to decrypt.
    pub ciphertext: Vec<u8>,
    /// The request's id, for logs.
    pub uid: String,
    /// The key Encrypt said it used.
    pub key_id: String,
}

/// `DecryptResponse { bytes plaintext = 1; }`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptResponse {
    /// The plaintext.
    pub plaintext: Vec<u8>,
}

impl StatusResponse {
    /// Wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_bytes(&mut o, 1, self.version.as_bytes());
        put_bytes(&mut o, 2, self.healthz.as_bytes());
        put_bytes(&mut o, 3, self.key_id.as_bytes());
        o
    }
}

impl EncryptResponse {
    /// Wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_bytes(&mut o, 1, &self.ciphertext);
        put_bytes(&mut o, 2, self.key_id.as_bytes());
        o
    }
}

impl DecryptResponse {
    /// Wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_bytes(&mut o, 1, &self.plaintext);
        o
    }
}

impl EncryptRequest {
    /// Decode; unknown fields are skipped.
    pub fn decode(b: &[u8]) -> Result<Self, &'static str> {
        let mut m = Self::default();
        for (field, value) in fields(b)? {
            match (field, value) {
                (1, Value::Bytes(v)) => m.plaintext = v.to_vec(),
                (2, Value::Bytes(v)) => m.uid = utf8(v)?,
                (1 | 2, _) => return Err("proto: wrong wire type"),
                _ => {}
            }
        }
        Ok(m)
    }

    /// Wire bytes (for tests and clients).
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_bytes(&mut o, 1, &self.plaintext);
        put_bytes(&mut o, 2, self.uid.as_bytes());
        o
    }
}

impl DecryptRequest {
    /// Decode; unknown fields, and the annotations, are skipped.
    pub fn decode(b: &[u8]) -> Result<Self, &'static str> {
        let mut m = Self::default();
        for (field, value) in fields(b)? {
            match (field, value) {
                (1, Value::Bytes(v)) => m.ciphertext = v.to_vec(),
                (2, Value::Bytes(v)) => m.uid = utf8(v)?,
                (3, Value::Bytes(v)) => m.key_id = utf8(v)?,
                (1..=4, Value::Varint(_)) => return Err("proto: wrong wire type"),
                _ => {}
            }
        }
        Ok(m)
    }

    /// Wire bytes (for tests and clients).
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_bytes(&mut o, 1, &self.ciphertext);
        put_bytes(&mut o, 2, self.uid.as_bytes());
        put_bytes(&mut o, 3, self.key_id.as_bytes());
        o
    }
}

/// A decoded field value.
pub enum Value<'a> {
    /// Wire type 0.
    Varint(u64),
    /// Wire type 2.
    Bytes(&'a [u8]),
    /// Wire types 1 and 5: skipped.
    Fixed,
}

/// Every field of a message, in order.
pub fn fields(b: &[u8]) -> Result<Vec<(u64, Value<'_>)>, &'static str> {
    let mut p = 0usize;
    let mut out = Vec::new();
    while p < b.len() {
        let key = varint(b, &mut p)?;
        let field = key >> 3;
        if field == 0 {
            return Err("proto: field 0");
        }
        let value = match key & 7 {
            0 => Value::Varint(varint(b, &mut p)?),
            1 => {
                p = p
                    .checked_add(8)
                    .filter(|&e| e <= b.len())
                    .ok_or("proto: truncated")?;
                Value::Fixed
            }
            2 => {
                let len = usize::try_from(varint(b, &mut p)?).map_err(|_| "proto: too long")?;
                let end = p
                    .checked_add(len)
                    .filter(|&e| e <= b.len())
                    .ok_or("proto: truncated")?;
                let v = &b[p..end];
                p = end;
                Value::Bytes(v)
            }
            5 => {
                p = p
                    .checked_add(4)
                    .filter(|&e| e <= b.len())
                    .ok_or("proto: truncated")?;
                Value::Fixed
            }
            _ => return Err("proto: unsupported wire type"),
        };
        out.push((field, value));
    }
    Ok(out)
}

fn varint(b: &[u8], p: &mut usize) -> Result<u64, &'static str> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*p).ok_or("proto: truncated varint")?;
        *p += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err("proto: varint too long")
}

fn utf8(v: &[u8]) -> Result<String, &'static str> {
    String::from_utf8(v.to_vec()).map_err(|_| "proto: a string is not UTF-8")
}

fn put_varint(o: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        o.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    o.push(v as u8);
}

/// A length-delimited field; proto3 omits an empty one.
fn put_bytes(o: &mut Vec<u8>, field: u64, v: &[u8]) {
    if v.is_empty() {
        return;
    }
    put_varint(o, field << 3 | 2);
    put_varint(o, v.len() as u64);
    o.extend_from_slice(v);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_and_unknown_fields_are_skipped() {
        let req = DecryptRequest {
            ciphertext: vec![1, 2, 3],
            uid: "u-1".into(),
            key_id: "k".into(),
        };
        let mut bytes = req.encode();
        // An annotations entry (field 4) and a varint field 9 a newer client might add.
        bytes.extend_from_slice(&[0x22, 0x03, 0x0a, 0x01, b'a', 0x48, 0x01]);
        assert_eq!(DecryptRequest::decode(&bytes).unwrap(), req);

        let enc = EncryptRequest {
            plaintext: vec![9; 300],
            uid: String::new(),
        };
        assert_eq!(EncryptRequest::decode(&enc.encode()).unwrap(), enc);

        // A status response as protoc writes it.
        let status = StatusResponse {
            version: "v2".into(),
            healthz: "ok".into(),
            key_id: "k1".into(),
        };
        assert_eq!(
            status.encode(),
            [0x0a, 2, b'v', b'2', 0x12, 2, b'o', b'k', 0x1a, 2, b'k', b'1']
        );
    }

    #[test]
    fn malformed_messages_are_refused() {
        assert!(EncryptRequest::decode(&[0x0a, 0x05, 1]).is_err());
        assert!(
            EncryptRequest::decode(&[0x08, 0x01]).is_err(),
            "varint plaintext"
        );
        assert!(EncryptRequest::decode(&[0x00]).is_err(), "field 0");
        assert!(DecryptRequest::decode(&[0x0b]).is_err(), "group wire type");
        assert!(
            DecryptRequest::decode(&[0x12, 0x01, 0xff]).is_err(),
            "bad utf8"
        );
    }
}
