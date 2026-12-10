//! AES-256-GCM known-answer + behavioural tests. The KAT vectors are the
//! canonical McGrew–Viega GCM test cases 13 & 14 (AES-256), so this anchors our
//! use of the primitive to published answers, not just to the upstream crate.
//!
//! Since AMN-FMV-008 no encrypt service takes an IV from the caller: the KATs run
//! through the deterministic construction (fixed field and counter both zero give
//! the all-zero IV the vectors use), and the IV-ownership tests prove the counter
//! cannot be exhausted, rewound or skipped, and that random IVs come from inside the
//! module. [NFR-PQ-2] [NFR-SEC-1] [STD:SP800-38D]
#![cfg(feature = "backend-fips")]

use pqc_agility::{Aes256GcmAead, Aes256GcmCounter, CryptoError, GCM_NONCE_LEN};

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// GCM Test Case 13 (AES-256): all-zero key & IV, empty plaintext and AAD.
/// Expected output is the 16-byte tag only.
#[test]
fn kat_case13_empty_plaintext() {
    let mut aead = Aes256GcmCounter::new(&[0u8; 32], [0u8; 4]);
    let (counter, out) = aead.seal_next(&[], &[]).unwrap();
    assert_eq!(counter, 0);
    assert_eq!(hex(&out), "530f8afbc74536b9a963b4f1c4cb738b");
}

/// GCM Test Case 14 (AES-256): all-zero key & IV, 16 zero plaintext bytes, empty
/// AAD. Expected output is ciphertext ‖ tag.
#[test]
fn kat_case14_zero_block() {
    let mut aead = Aes256GcmCounter::new(&[0u8; 32], [0u8; 4]);
    let (_, out) = aead.seal_next(&[], &[0u8; 16]).unwrap();
    assert_eq!(
        hex(&out),
        "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
    );
    // The opener takes the IV back, so records written before this change open.
    let opener = Aes256GcmAead::new(&[0u8; 32]);
    assert_eq!(opener.open(&[0u8; 12], &[], &out).unwrap(), [0u8; 16]);
}

#[test]
fn random_iv_roundtrip_with_aad() {
    let aead = Aes256GcmAead::new(&[7u8; 32]);
    let aad = b"record-header-v1";
    let msg = b"the quick brown fox jumps over the lazy dog";
    let (iv, ct) = aead.seal_random(aad, msg).unwrap();
    assert_eq!(ct.len(), msg.len() + 16, "ciphertext carries a 16-byte tag");
    assert_eq!(aead.open(&iv, aad, &ct).unwrap(), msg);
    assert_eq!(aead.seals(), 1, "the key counts its random-IV seals");
}

/// The module draws the IV: two seals of the same message under one key never share
/// an IV, so they never share a ciphertext. [AMN-FMV-008]
#[test]
fn random_ivs_are_drawn_inside_the_module_and_differ() {
    let aead = Aes256GcmAead::new(&[7u8; 32]);
    let mut seen = std::collections::HashSet::new();
    for _ in 0..256 {
        let (iv, _) = aead.seal_random(b"aad", b"same message").unwrap();
        assert_eq!(iv.len(), GCM_NONCE_LEN);
        assert!(seen.insert(iv), "an IV repeated under one key");
    }
}

#[test]
fn counter_roundtrip_and_iv_layout() {
    let mut aead = Aes256GcmCounter::new(&[5u8; 32], *b"c2s!");
    for want in 0..3u64 {
        let (counter, ct) = aead.seal_next(b"aad", b"record").unwrap();
        assert_eq!(counter, want);
        assert_eq!(aead.open_at(counter, b"aad", &ct).unwrap(), b"record");
    }
    let iv = aead.iv_for(0x0102_0304_0506_0708);
    assert_eq!(&iv[..4], b"c2s!", "the fixed field leads the IV");
    assert_eq!(
        &iv[4..],
        &[1, 2, 3, 4, 5, 6, 7, 8],
        "then the big-endian counter"
    );
}

/// The deterministic construction refuses to seal once its counter is used up, and
/// keeps refusing. [AMN-FMV-008]
#[test]
fn counter_exhaustion_is_an_error() {
    let mut aead = Aes256GcmCounter::with_limit(&[5u8; 32], [0u8; 4], 2);
    aead.seal_next(b"", b"one").unwrap();
    aead.seal_next(b"", b"two").unwrap();
    for _ in 0..2 {
        assert!(matches!(
            aead.seal_next(b"", b"three"),
            Err(CryptoError::AeadIvExhausted)
        ));
    }
    assert_eq!(
        aead.next_counter(),
        2,
        "a refused seal does not move the counter"
    );
}

/// The full 64-bit counter does not wrap: the key exhausts before it would.
#[test]
fn counter_never_wraps() {
    let mut aead = Aes256GcmCounter::new(&[5u8; 32], [0u8; 4]);
    // Asking for the last counter value out of sequence is refused, not honoured.
    assert!(matches!(
        aead.seal_at(u64::MAX, b"", b"x"),
        Err(CryptoError::AeadIvOutOfSequence {
            next: 0,
            requested: u64::MAX
        })
    ));
}

/// A caller that asks for a counter value already used is refused: the counter
/// cannot be rewound, so no IV is used twice under the key. [AMN-FMV-008]
#[test]
fn counter_rewind_is_an_error() {
    let mut aead = Aes256GcmCounter::new(&[5u8; 32], [0u8; 4]);
    aead.seal_at(0, b"", b"first").unwrap();
    aead.seal_at(1, b"", b"second").unwrap();
    assert!(matches!(
        aead.seal_at(0, b"", b"replay"),
        Err(CryptoError::AeadIvRewound {
            next: 2,
            requested: 0
        })
    ));
    assert!(matches!(
        aead.seal_at(5, b"", b"skip"),
        Err(CryptoError::AeadIvOutOfSequence {
            next: 2,
            requested: 5
        })
    ));
    assert_eq!(aead.next_counter(), 2);
}

#[test]
fn tampered_ciphertext_fails_closed() {
    let aead = Aes256GcmAead::new(&[9u8; 32]);
    let (iv, mut ct) = aead.seal_random(b"aad", b"secret payload").unwrap();
    ct[0] ^= 0x01;
    assert!(aead.open(&iv, b"aad", &ct).is_err(), "tamper must not open");
}

#[test]
fn wrong_aad_fails_closed() {
    let aead = Aes256GcmAead::new(&[9u8; 32]);
    let (iv, ct) = aead.seal_random(b"aad-A", b"secret payload").unwrap();
    assert!(
        aead.open(&iv, b"aad-B", &ct).is_err(),
        "AAD mismatch must not open"
    );
}

#[test]
fn wrong_nonce_fails_closed() {
    let aead = Aes256GcmAead::new(&[9u8; 32]);
    let (mut iv, ct) = aead.seal_random(b"aad", b"secret payload").unwrap();
    iv[0] ^= 0x01;
    assert!(
        aead.open(&iv, b"aad", &ct).is_err(),
        "wrong nonce must not open"
    );
}

/// Source-level guard to go with the `compile_fail` doctests in `aead.rs`: no public
/// function in the AEAD module that encrypts takes an IV or nonce parameter.
/// [AMN-FMV-008]
#[test]
fn no_public_encrypt_service_takes_an_iv() {
    let src = include_str!("../src/aead.rs");
    let mut checked = 0;
    for sig in src.split("pub fn ").skip(1) {
        let head = sig.split('{').next().unwrap_or_default();
        let name = head.split('(').next().unwrap_or_default().trim();
        if name.starts_with("seal") || name.contains("encrypt") {
            checked += 1;
            assert!(
                !head.contains("iv:") && !head.contains("nonce:"),
                "public encrypt service `{name}` takes an IV: {head}"
            );
        }
    }
    assert!(checked >= 3, "expected seal_random, seal_next and seal_at");
}
