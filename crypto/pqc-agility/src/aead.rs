//! AES-256-GCM authenticated encryption. One vetted implementation shared by the
//! whole platform: PQ-mTLS record protection in transit, and envelope encryption
//! at rest (KMS). No service re-rolls AEAD. [NFR-PQ-2] [NFR-SEC-1] [KDD-1]
//!
//! The bulk cipher is *not* post-quantum-sensitive: AES-256 has a 256-bit key, so
//! Grover's algorithm leaves an effective 128-bit security level. What must be
//! post-quantum is the *key agreement* that produces the key — handled by the
//! ML-KEM hybrid in [`crate::kem`]. Keys here are always 256-bit.
//!
//! ## IV generation happens here, never in the caller (AMN-FMV-008)
//!
//! No encrypt service in this module accepts an IV. There are two, one per
//! SP 800-38D construction, and the key object owns the state that keeps every IV
//! unique under it:
//!
//! - [`Aes256GcmAead::seal_random`]: **random construction** (SP 800-38D §8.2.2,
//!   FIPS 140-3 IG C.H scenario 2). The module draws a 96-bit IV from the operating
//!   system's CSPRNG and returns it with the ciphertext; the key refuses a seal after
//!   2^32 of them (§8.3).
//! - [`Aes256GcmCounter`]: **deterministic construction** (SP 800-38D §8.2.1, IG C.H
//!   scenario 3). The IV is a 32-bit fixed field (direction or device) followed by a
//!   64-bit invocation counter the key object owns. The counter starts at zero,
//!   advances by one per seal, cannot be rewound, and refuses to wrap: the seal after
//!   the last counter value is [`CryptoError::AeadIvExhausted`]. The PQ-mTLS record
//!   layer uses this one, with the record sequence as the counter.
//!
//! Decryption still takes the stored or derived IV ([`Aes256GcmAead::open`],
//! [`Aes256GcmCounter::open_at`]), so every on-disk and on-wire format written before
//! this change still opens.
//!
//! The old caller-supplied-IV encrypt call is gone, and must stay gone:
//!
//! ```compile_fail
//! let aead = pqc_agility::Aes256GcmAead::new(&[0u8; 32]);
//! let _ = aead.seal(&[0u8; 12], b"aad", b"plaintext");
//! ```
//!
//! ```compile_fail
//! let mut ctr = pqc_agility::Aes256GcmCounter::new(&[0u8; 32], [0u8; 4]);
//! let _ = ctr.seal_with_iv(&[0u8; 12], b"aad", b"plaintext");
//! ```

use core::sync::atomic::{AtomicU64, Ordering};

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Key, KeyInit};

use crate::error::CryptoError;
use crate::rng::OsRng;

/// AES-256 key length in bytes.
pub const AES256_KEY_LEN: usize = 32;
/// GCM nonce length in bytes (96-bit, the standard/most-efficient size).
pub const GCM_NONCE_LEN: usize = 12;
/// GCM authentication-tag length in bytes.
pub const GCM_TAG_LEN: usize = 16;
/// Length of the deterministic construction's fixed field, in bytes.
pub const GCM_FIXED_FIELD_LEN: usize = 4;
/// The most random-IV seals one key performs: SP 800-38D §8.3 caps the random
/// construction at 2^32 invocations per key. [AMN-FMV-008]
pub const GCM_RANDOM_IV_LIMIT: u64 = 1 << 32;

fn encrypt(
    cipher: &Aes256Gcm,
    iv: &[u8; GCM_NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    cipher
        .encrypt(
            GenericArray::from_slice(iv),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| CryptoError::AeadFailed)
}

fn decrypt(
    cipher: &Aes256Gcm,
    iv: &[u8; GCM_NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    cipher
        .decrypt(
            GenericArray::from_slice(iv),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| CryptoError::AeadFailed)
}

fn cipher_for(key: &[u8; AES256_KEY_LEN]) -> Aes256Gcm {
    Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key))
}

/// An AES-256-GCM key for the random-IV construction: each seal draws its own
/// 96-bit IV inside the module and returns it. [AMN-FMV-008]
pub struct Aes256GcmAead {
    cipher: Aes256Gcm,
    /// Random-IV seals performed under this key, against [`GCM_RANDOM_IV_LIMIT`].
    sealed: AtomicU64,
}

impl Aes256GcmAead {
    /// Construct from a 256-bit key.
    pub fn new(key: &[u8; AES256_KEY_LEN]) -> Self {
        Self {
            cipher: cipher_for(key),
            sealed: AtomicU64::new(0),
        }
    }

    /// Seal `plaintext`, binding `aad`, under a fresh 96-bit IV the module draws
    /// from the OS CSPRNG. Returns `(iv, ciphertext ‖ tag)`; the caller stores the
    /// IV beside the ciphertext to open it later.
    ///
    /// Fails with [`CryptoError::AeadIvExhausted`] once this key has sealed
    /// [`GCM_RANDOM_IV_LIMIT`] times, and with [`CryptoError::RngFailure`] if the
    /// CSPRNG fails; nothing is encrypted in either case.
    pub fn seal_random(
        &self,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<([u8; GCM_NONCE_LEN], Vec<u8>), CryptoError> {
        // Claim an invocation first, so concurrent seals cannot both pass the limit.
        self.sealed
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < GCM_RANDOM_IV_LIMIT).then_some(n + 1)
            })
            .map_err(|_| CryptoError::AeadIvExhausted)?;
        let mut iv = [0u8; GCM_NONCE_LEN];
        OsRng.try_fill(&mut iv)?;
        let ct = encrypt(&self.cipher, &iv, aad, plaintext)?;
        Ok((iv, ct))
    }

    /// Open `ciphertext ‖ tag` under the `iv` it was sealed with, checking `aad`.
    /// Fails closed with [`CryptoError::AeadFailed`] on any tag mismatch or tamper —
    /// the plaintext is never returned unless the tag verifies.
    pub fn open(
        &self,
        iv: &[u8; GCM_NONCE_LEN],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        decrypt(&self.cipher, iv, aad, ciphertext)
    }

    /// How many random-IV seals this key has performed.
    pub fn seals(&self) -> u64 {
        self.sealed.load(Ordering::SeqCst)
    }
}

/// An AES-256-GCM key for the deterministic-IV construction: `IV = fixed ‖ counter`,
/// a 32-bit fixed field naming the direction or device and a 64-bit invocation
/// counter the key object owns. The counter advances by one per seal, cannot be
/// rewound, and does not wrap. [AMN-FMV-008]
///
/// One key must have one `Aes256GcmCounter` per fixed field for its whole life; the
/// PQ-mTLS record layer derives a fresh key per direction and epoch, so each key has
/// exactly one.
pub struct Aes256GcmCounter {
    cipher: Aes256Gcm,
    fixed: [u8; GCM_FIXED_FIELD_LEN],
    /// The counter value the next seal uses.
    next: u64,
    /// The number of counter values this key may use: seals use `0..limit`.
    limit: u64,
}

impl Aes256GcmCounter {
    /// A key whose counter may run through every 64-bit value but the last.
    pub fn new(key: &[u8; AES256_KEY_LEN], fixed: [u8; GCM_FIXED_FIELD_LEN]) -> Self {
        Self::with_limit(key, fixed, u64::MAX)
    }

    /// A key that performs at most `limit` seals (counter values `0..limit`). A
    /// protocol with its own rekey bound sets it here, so the module enforces it too.
    pub fn with_limit(
        key: &[u8; AES256_KEY_LEN],
        fixed: [u8; GCM_FIXED_FIELD_LEN],
        limit: u64,
    ) -> Self {
        Self {
            cipher: cipher_for(key),
            fixed,
            next: 0,
            limit,
        }
    }

    /// The IV for counter value `counter` under this key's fixed field.
    pub fn iv_for(&self, counter: u64) -> [u8; GCM_NONCE_LEN] {
        let mut iv = [0u8; GCM_NONCE_LEN];
        iv[..GCM_FIXED_FIELD_LEN].copy_from_slice(&self.fixed);
        iv[GCM_FIXED_FIELD_LEN..].copy_from_slice(&counter.to_be_bytes());
        iv
    }

    /// The counter value the next seal will use.
    pub fn next_counter(&self) -> u64 {
        self.next
    }

    /// Seal under the next counter value. Returns `(counter, ciphertext ‖ tag)`.
    /// Fails with [`CryptoError::AeadIvExhausted`] once the counter has used its
    /// last value.
    pub fn seal_next(
        &mut self,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<(u64, Vec<u8>), CryptoError> {
        let counter = self.next;
        let ct = self.seal_at(counter, aad, plaintext)?;
        Ok((counter, ct))
    }

    /// Seal under counter value `counter`, which must be the key's next one: a
    /// protocol that tracks its own sequence number (the record layer) passes it here
    /// so the two cannot drift. A value below the next one is
    /// [`CryptoError::AeadIvRewound`]; above it, [`CryptoError::AeadIvOutOfSequence`];
    /// at the limit, [`CryptoError::AeadIvExhausted`]. Nothing is encrypted on error.
    pub fn seal_at(
        &mut self,
        counter: u64,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        if counter < self.next {
            return Err(CryptoError::AeadIvRewound {
                next: self.next,
                requested: counter,
            });
        }
        if self.next >= self.limit {
            return Err(CryptoError::AeadIvExhausted);
        }
        if counter > self.next {
            return Err(CryptoError::AeadIvOutOfSequence {
                next: self.next,
                requested: counter,
            });
        }
        let ct = encrypt(&self.cipher, &self.iv_for(counter), aad, plaintext)?;
        // `counter < limit <= u64::MAX`, so this cannot overflow.
        self.next = counter + 1;
        Ok(ct)
    }

    /// Open a record sealed under counter value `counter` with this key's fixed
    /// field. Opening does not move the seal counter.
    pub fn open_at(
        &self,
        counter: u64,
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        decrypt(&self.cipher, &self.iv_for(counter), aad, ciphertext)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A random-IV key refuses its 2^32+1th seal (SP 800-38D §8.3). [AMN-FMV-008]
    #[test]
    fn random_iv_key_refuses_past_its_limit() {
        let aead = Aes256GcmAead::new(&[1u8; 32]);
        aead.sealed.store(GCM_RANDOM_IV_LIMIT - 1, Ordering::SeqCst);
        aead.seal_random(b"", b"last").unwrap();
        assert!(matches!(
            aead.seal_random(b"", b"one too many"),
            Err(CryptoError::AeadIvExhausted)
        ));
        assert_eq!(aead.seals(), GCM_RANDOM_IV_LIMIT);
    }
}
