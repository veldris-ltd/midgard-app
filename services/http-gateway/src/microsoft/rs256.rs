//! RS256 verification (RSASSA-PKCS1-v1_5 with SHA-256, RFC 8017 §8.2.2), for the one
//! thing in the enclosure signed with RSA: Microsoft's identity tokens. [RF-IAM-4] [RC-29]
//!
//! It verifies and nothing else, on public values only, so its running time gives
//! nothing away and there is no private key to protect. No vetted RSA crate is vendored:
//! the usual one carries a timing advisory on its private operations. The encoded
//! message is built and compared whole, never parsed, which is what makes forgeries by
//! loose padding impossible. RSA is not post-quantum: see the residual risk register.

use pqc_agility::hash::sha256;

/// The public exponent Microsoft's keys use, and the only one accepted.
const EXPONENT: [u8; 3] = [1, 0, 1];
/// The DER of `DigestInfo` for SHA-256, up to the digest.
const DIGEST_INFO: [u8; 19] = [
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// Whether `signature` is `message`'s under the RSA key (`modulus`, `exponent`), both
/// big-endian. A modulus outside 2048 to 4096 bits, or an exponent other than 65537, is
/// refused.
pub fn verify(modulus: &[u8], exponent: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let modulus = strip(modulus);
    if !(256..=512).contains(&modulus.len())
        || modulus[0] < 0x80
        || modulus[modulus.len() - 1] & 1 == 0
        || strip(exponent) != EXPONENT
        || signature.len() != modulus.len()
        || signature >= modulus
    {
        return false;
    }
    let mut expected = vec![0xff; modulus.len()];
    let digest_at = modulus.len() - 32;
    let info_at = digest_at - DIGEST_INFO.len();
    expected[0] = 0;
    expected[1] = 1;
    expected[info_at - 1] = 0;
    expected[info_at..digest_at].copy_from_slice(&DIGEST_INFO);
    expected[digest_at..].copy_from_slice(&sha256(message));
    power(signature, &EXPONENT, modulus) == expected
}

fn strip(bytes: &[u8]) -> &[u8] {
    let zeros = bytes.iter().take_while(|b| **b == 0).count();
    &bytes[zeros..]
}

/// `base ^ exponent mod modulus`, big-endian, as long as `modulus`, which is odd and
/// greater than `base`. Montgomery multiplication on 64-bit limbs.
fn power(base: &[u8], exponent: &[u8], modulus: &[u8]) -> Vec<u8> {
    let n = limbs(modulus, modulus.len().div_ceil(8));
    let size = n.len();
    // -n^-1 mod 2^64, by Newton's iteration: each step doubles the bits that are right.
    let mut inverse = 1u64;
    for _ in 0..6 {
        inverse = inverse.wrapping_mul(2u64.wrapping_sub(n[0].wrapping_mul(inverse)));
    }
    let inverse = inverse.wrapping_neg();
    // R mod n and R^2 mod n, by doubling 1.
    let mut one = vec![0u64; size];
    one[0] = 1;
    for _ in 0..64 * size {
        double(&mut one, &n);
    }
    let mut square = one.clone();
    for _ in 0..64 * size {
        double(&mut square, &n);
    }
    let base = multiply(&limbs(base, size), &square, &n, inverse);
    let mut out = one;
    for bit in exponent
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1))
    {
        out = multiply(&out, &out, &n, inverse);
        if bit == 1 {
            out = multiply(&out, &base, &n, inverse);
        }
    }
    let mut plain = vec![0u64; size];
    plain[0] = 1;
    let out = multiply(&out, &plain, &n, inverse);
    let bytes: Vec<u8> = out.iter().rev().flat_map(|l| l.to_be_bytes()).collect();
    bytes[bytes.len() - modulus.len()..].to_vec()
}

/// Big-endian bytes as `size` little-endian limbs.
fn limbs(bytes: &[u8], size: usize) -> Vec<u64> {
    let mut out = vec![0u64; size];
    for (i, byte) in bytes.iter().rev().enumerate() {
        out[i / 8] |= u64::from(*byte) << (8 * (i % 8));
    }
    out
}

/// Take `n` from `a` when `a`, with `carry` above it, is not less than `n`.
fn reduce(a: &mut [u64], carry: bool, n: &[u64]) {
    if !carry && a.iter().rev().lt(n.iter().rev()) {
        return;
    }
    let mut borrow = false;
    for (x, y) in a.iter_mut().zip(n) {
        let (d, b1) = x.overflowing_sub(*y);
        let (d, b2) = d.overflowing_sub(u64::from(borrow));
        *x = d;
        borrow = b1 || b2;
    }
}

fn double(a: &mut [u64], n: &[u64]) {
    let mut carry = 0;
    for x in a.iter_mut() {
        let next = *x >> 63;
        *x = *x << 1 | carry;
        carry = next;
    }
    reduce(a, carry == 1, n);
}

/// `a * b * R^-1 mod n`.
fn multiply(a: &[u64], b: &[u64], n: &[u64], inverse: u64) -> Vec<u64> {
    let size = n.len();
    let mut t = vec![0u64; size + 2];
    let add = |t: &mut [u64], x: &[u64], y: u64| {
        let mut carry = 0u128;
        for (i, limb) in x.iter().enumerate() {
            let sum = u128::from(t[i]) + u128::from(*limb) * u128::from(y) + carry;
            t[i] = sum as u64;
            carry = sum >> 64;
        }
        let sum = u128::from(t[size]) + carry;
        t[size] = sum as u64;
        t[size + 1] += (sum >> 64) as u64;
    };
    for limb in b {
        add(&mut t, a, *limb);
        let m = t[0].wrapping_mul(inverse);
        add(&mut t, n, m);
        t.remove(0);
        t.push(0);
    }
    let carry = t[size] != 0;
    t.truncate(size);
    reduce(&mut t, carry, n);
    t
}

/// A key pair made for these tests, and its signing, which nothing else needs.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    include!("test_key.rs");

    /// Sign `message` with the test key.
    pub fn sign(message: &[u8]) -> Vec<u8> {
        let n = modulus();
        let mut em = vec![0xff; n.len()];
        let at = n.len() - 32;
        em[0] = 0;
        em[1] = 1;
        em[at - 20] = 0;
        em[at - 19..at].copy_from_slice(&DIGEST_INFO);
        em[at..].copy_from_slice(&sha256(message));
        power(&em, &crate::hex_decode(PRIVATE_EXPONENT).unwrap(), &n)
    }

    pub fn modulus() -> Vec<u8> {
        crate::hex_decode(MODULUS).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn a_signature_openssl_made_verifies_and_ours_is_the_same() {
        let made = crate::hex_decode(OPENSSL_SIGNATURE).unwrap();
        assert!(verify(&modulus(), &EXPONENT, b"midgard", &made));
        assert_eq!(sign(b"midgard"), made);
        for (n, m, s) in [(N3072, "3072", S3072), (N4096, "4096", S4096)] {
            let (n, s) = (crate::hex_decode(n).unwrap(), crate::hex_decode(s).unwrap());
            assert!(verify(&n, &EXPONENT, m.as_bytes(), &s), "{m}");
        }
    }

    #[test]
    fn anything_changed_is_refused() {
        let n = modulus();
        let good = sign(b"midgard");
        assert!(!verify(&n, &EXPONENT, b"Midgard", &good));
        for at in [0, 100, 255] {
            let mut bad = good.clone();
            bad[at] ^= 1;
            assert!(!verify(&n, &EXPONENT, b"midgard", &bad));
        }
        assert!(!verify(&n, &EXPONENT, b"midgard", &good[1..]));
        assert!(!verify(&n, &EXPONENT, b"midgard", &n));
        assert!(!verify(&n, &EXPONENT, b"midgard", &[0; 256]));
        // An exponent of 1 would let anyone "sign"; a short modulus can be factored.
        assert!(!verify(&n, &[1], b"midgard", &good));
        assert!(!verify(&n, &[3], b"midgard", &good));
        assert!(!verify(&n[..128], &EXPONENT, b"midgard", &good[..128]));
        assert!(!verify(&[], &EXPONENT, b"midgard", &[]));
    }

    #[test]
    fn loose_padding_is_refused() {
        // The digest in the right place, with bytes after it (Bleichenbacher 2006), or
        // with a padding byte that is not 0xff.
        let n = modulus();
        let d = crate::hex_decode(PRIVATE_EXPONENT).unwrap();
        let mut em = vec![0xff; 256];
        em[0] = 0;
        em[1] = 1;
        em[10] = 0;
        em[11..30].copy_from_slice(&DIGEST_INFO);
        em[30..62].copy_from_slice(&sha256(b"midgard"));
        assert!(!verify(&n, &EXPONENT, b"midgard", &power(&em, &d, &n)));
        let mut em = power(&sign(b"midgard"), &EXPONENT, &n);
        em[50] = 0xfe;
        assert!(!verify(&n, &EXPONENT, b"midgard", &power(&em, &d, &n)));
    }
}
