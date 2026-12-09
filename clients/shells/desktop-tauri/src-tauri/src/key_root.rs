//! The Windows platform key root the core calls back: it seals and unseals the core's
//! 32-byte data key, and nothing else. `[FR-C-2]` `[DD-6]` `[NFR-PQ-2]` `[RF-CL-5]`
//! `[AC-RF-CL-5d]`
//!
//! Two kinds, chosen at enrolment and recorded with the sealed keys:
//!
//! - **TPM.** A non-exportable RSA-2048 key in the Microsoft Platform Crypto Provider
//!   (the TPM), persisted for this Windows user under [`TPM_KEY_NAME`]. `seal` is
//!   RSA-OAEP (SHA-256) encryption under it, `unseal` decryption inside the TPM, so the
//!   data key opens only on this machine, for this user. `hardware_backed` is true.
//! - **DPAPI.** Where there is no usable TPM: `CryptProtectData` bound to this Windows
//!   user, with this app's entropy. `hardware_backed` is false, and the core's custody
//!   chip says so.
//!
//! Both ask for the device owner's presence before every `unseal`: Windows Hello over
//! the Midgard window (`presence.rs`), as the Mac app asks for Touch ID or the
//! password. The core is told the truth about the floor either way.

use std::fmt;

use midgard_client_ffi::{KeyRoot, KeyRootError};

/// The TPM key's name in the Platform Crypto Provider (per Windows user).
pub const TPM_KEY_NAME: &str = "Veldris Midgard data key root";

/// Extra entropy for DPAPI, so another app of this user cannot open the blob by
/// calling `CryptUnprotectData` without knowing it.
const DPAPI_ENTROPY: &[u8] = b"io.veldris.midgard/key-root/v1";

/// The data key the core seals is 32 bytes; nothing else is ever sealed here.
const DATA_KEY_LEN: usize = 32;

/// Which platform mechanism holds the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The TPM, through the Platform Crypto Provider.
    Tpm,
    /// DPAPI, bound to the Windows user (software).
    Dpapi,
}

impl Kind {
    /// The word recorded beside the sealed keys.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Tpm => "tpm",
            Kind::Dpapi => "dpapi",
        }
    }

    /// The kind a recorded word names.
    pub fn from_word(word: &str) -> Option<Kind> {
        match word.trim() {
            "tpm" => Some(Kind::Tpm),
            "dpapi" => Some(Kind::Dpapi),
            _ => None,
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.word())
    }
}

/// The key root of one kind.
#[derive(Debug)]
pub struct WindowsKeyRoot {
    kind: Kind,
}

impl WindowsKeyRoot {
    /// A key root of `kind`, as recorded at enrolment.
    pub fn of(kind: Kind) -> Self {
        WindowsKeyRoot { kind }
    }

    /// The best kind this machine offers now: the TPM if its key can be opened or
    /// made, DPAPI otherwise.
    pub fn best() -> Self {
        let kind = if platform::tpm_key().is_ok() {
            Kind::Tpm
        } else {
            Kind::Dpapi
        };
        WindowsKeyRoot { kind }
    }

    /// The kind.
    pub fn kind(&self) -> Kind {
        self.kind
    }
}

impl KeyRoot for WindowsKeyRoot {
    fn seal(&self, data_key: Vec<u8>) -> Result<Vec<u8>, KeyRootError> {
        if data_key.len() != DATA_KEY_LEN {
            return Err(KeyRootError::Malformed {
                detail: format!("a data key is {DATA_KEY_LEN} bytes, not {}", data_key.len()),
            });
        }
        let mut data_key = data_key;
        let sealed = match self.kind {
            Kind::Tpm => platform::tpm_encrypt(&data_key),
            Kind::Dpapi => platform::dpapi_protect(&data_key),
        };
        wipe(&mut data_key);
        sealed
    }

    fn unseal(&self, sealed: Vec<u8>) -> Result<Vec<u8>, KeyRootError> {
        crate::presence::confirm()?;
        let key = match self.kind {
            Kind::Tpm => platform::tpm_decrypt(&sealed)?,
            Kind::Dpapi => platform::dpapi_unprotect(&sealed)?,
        };
        if key.len() != DATA_KEY_LEN {
            let mut key = key;
            wipe(&mut key);
            return Err(KeyRootError::Unseal);
        }
        Ok(key)
    }

    fn hardware_backed(&self) -> bool {
        self.kind == Kind::Tpm
    }
}

impl WindowsKeyRoot {
    /// Reset this device: delete the TPM key, so nothing it sealed opens again (the
    /// Mac app's `destroyKey`). DPAPI has no key of the app's own to delete: its sealed
    /// keys go with the store's files. No key, nothing to do.
    pub fn destroy(&self) -> Result<(), KeyRootError> {
        match self.kind {
            Kind::Tpm => platform::tpm_delete(),
            Kind::Dpapi => Ok(()),
        }
    }
}

/// Seal and unseal with DPAPI, for the host's own small secrets (the recorded key root
/// kind and the kept generations): bound to this Windows user and this app's entropy,
/// so a file put back from elsewhere, or edited, does not open.
pub fn protect(plain: &[u8]) -> Result<Vec<u8>, KeyRootError> {
    platform::dpapi_protect(plain)
}

/// See [`protect`].
pub fn unprotect(blob: &[u8]) -> Result<Vec<u8>, KeyRootError> {
    platform::dpapi_unprotect(blob)
}

/// Overwrite a buffer that held key material before it is freed.
pub fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: a valid, aligned, exclusive reference to a byte of `buf`.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[cfg(windows)]
mod platform {
    //! The Windows calls: NCrypt (the TPM) and DPAPI.

    use std::ptr::{null, null_mut};

    use midgard_client_ffi::KeyRootError;
    use windows_sys::Win32::Foundation::{LocalFree, NTE_BAD_KEYSET};
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, NCryptCreatePersistedKey, NCryptDecrypt,
        NCryptDeleteKey, NCryptEncrypt, NCryptFinalizeKey, NCryptFreeObject, NCryptOpenKey,
        NCryptOpenStorageProvider, NCryptSetProperty, BCRYPT_OAEP_PADDING_INFO,
        BCRYPT_RSA_ALGORITHM, BCRYPT_SHA256_ALGORITHM, CRYPTPROTECT_UI_FORBIDDEN,
        CRYPT_INTEGER_BLOB, MS_PLATFORM_CRYPTO_PROVIDER, NCRYPT_HANDLE, NCRYPT_KEY_HANDLE,
        NCRYPT_LENGTH_PROPERTY, NCRYPT_PAD_OAEP_FLAG, NCRYPT_PROV_HANDLE,
    };

    use super::{wipe, DPAPI_ENTROPY, TPM_KEY_NAME};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn unavailable(what: &str, status: i32) -> KeyRootError {
        KeyRootError::PlatformUnavailable {
            detail: format!("{what} failed (0x{:08x})", status as u32),
        }
    }

    /// An NCrypt handle, freed on drop.
    pub(super) struct Handle(NCRYPT_HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: a handle NCrypt gave us, freed once.
                unsafe { NCryptFreeObject(self.0) };
            }
        }
    }

    /// Open this user's TPM key, making it (RSA-2048, not exportable) if there is none.
    pub(super) fn tpm_key() -> Result<(Handle, Handle), KeyRootError> {
        let provider_name = MS_PLATFORM_CRYPTO_PROVIDER;
        let mut prov: NCRYPT_PROV_HANDLE = 0;
        // SAFETY: out-pointer to a handle; the provider name is a static wide string.
        let s = unsafe { NCryptOpenStorageProvider(&mut prov, provider_name, 0) };
        if s != 0 {
            return Err(unavailable("opening the TPM's key storage provider", s));
        }
        let prov = Handle(prov);
        let name = wide(TPM_KEY_NAME);
        let mut key: NCRYPT_KEY_HANDLE = 0;
        // SAFETY: valid provider handle, NUL-terminated name, out-pointer.
        let s = unsafe { NCryptOpenKey(prov.0, &mut key, name.as_ptr(), 0, 0) };
        if s == 0 {
            return Ok((prov, Handle(key)));
        }
        if s != NTE_BAD_KEYSET {
            return Err(unavailable("opening the TPM key", s));
        }
        let alg = BCRYPT_RSA_ALGORITHM;
        // SAFETY: as above; the algorithm id is a static wide string.
        let s = unsafe { NCryptCreatePersistedKey(prov.0, &mut key, alg, name.as_ptr(), 0, 0) };
        if s != 0 {
            return Err(unavailable("creating the TPM key", s));
        }
        let key = Handle(key);
        let bits: u32 = 2048;
        // SAFETY: a key handle not yet finalised; the property value is 4 bytes.
        let s = unsafe {
            NCryptSetProperty(
                key.0,
                NCRYPT_LENGTH_PROPERTY,
                (&bits as *const u32).cast(),
                4,
                0,
            )
        };
        if s != 0 {
            return Err(unavailable("setting the TPM key's length", s));
        }
        // No NCRYPT_EXPORT_POLICY_PROPERTY: the default is not exportable.
        // SAFETY: the key handle above.
        let s = unsafe { NCryptFinalizeKey(key.0, 0) };
        if s != 0 {
            return Err(unavailable("finalising the TPM key", s));
        }
        Ok((prov, key))
    }

    /// Delete this user's TPM key; none, nothing to do.
    pub(super) fn tpm_delete() -> Result<(), KeyRootError> {
        let mut prov: NCRYPT_PROV_HANDLE = 0;
        // SAFETY: out-pointer to a handle; the provider name is a static wide string.
        let s = unsafe { NCryptOpenStorageProvider(&mut prov, MS_PLATFORM_CRYPTO_PROVIDER, 0) };
        if s != 0 {
            return Err(unavailable("opening the TPM's key storage provider", s));
        }
        let prov = Handle(prov);
        let name = wide(TPM_KEY_NAME);
        let mut key: NCRYPT_KEY_HANDLE = 0;
        // SAFETY: valid provider handle, NUL-terminated name, out-pointer.
        let s = unsafe { NCryptOpenKey(prov.0, &mut key, name.as_ptr(), 0, 0) };
        if s == NTE_BAD_KEYSET {
            return Ok(());
        }
        if s != 0 {
            return Err(unavailable("opening the TPM key", s));
        }
        // SAFETY: the key handle just opened. NCryptDeleteKey frees it on success; on
        // failure it is still ours, and freed below.
        let s = unsafe { NCryptDeleteKey(key, 0) };
        if s != 0 {
            drop(Handle(key));
            return Err(unavailable("deleting the TPM key", s));
        }
        Ok(())
    }

    fn oaep() -> BCRYPT_OAEP_PADDING_INFO {
        BCRYPT_OAEP_PADDING_INFO {
            pszAlgId: BCRYPT_SHA256_ALGORITHM,
            pbLabel: null_mut(),
            cbLabel: 0,
        }
    }

    pub(super) fn tpm_encrypt(plain: &[u8]) -> Result<Vec<u8>, KeyRootError> {
        let (_prov, key) = tpm_key()?;
        let pad = oaep();
        let mut len: u32 = 0;
        // SAFETY: size query: no output buffer.
        let s = unsafe {
            NCryptEncrypt(
                key.0,
                plain.as_ptr(),
                plain.len() as u32,
                (&pad as *const BCRYPT_OAEP_PADDING_INFO).cast(),
                null_mut(),
                0,
                &mut len,
                NCRYPT_PAD_OAEP_FLAG,
            )
        };
        if s != 0 {
            return Err(unavailable("sizing the TPM encryption", s));
        }
        let mut out = vec![0u8; len as usize];
        // SAFETY: an output buffer of the size NCrypt asked for.
        let s = unsafe {
            NCryptEncrypt(
                key.0,
                plain.as_ptr(),
                plain.len() as u32,
                (&pad as *const BCRYPT_OAEP_PADDING_INFO).cast(),
                out.as_mut_ptr(),
                out.len() as u32,
                &mut len,
                NCRYPT_PAD_OAEP_FLAG,
            )
        };
        if s != 0 {
            return Err(unavailable("encrypting under the TPM key", s));
        }
        out.truncate(len as usize);
        Ok(out)
    }

    pub(super) fn tpm_decrypt(sealed: &[u8]) -> Result<Vec<u8>, KeyRootError> {
        // RSA-2048: every ciphertext is exactly 256 bytes.
        if sealed.len() != 256 {
            return Err(KeyRootError::Malformed {
                detail: format!("a TPM-sealed key is 256 bytes, not {}", sealed.len()),
            });
        }
        let (_prov, key) = tpm_key()?;
        let pad = oaep();
        let mut out = vec![0u8; 256];
        let mut len: u32 = 0;
        // SAFETY: input and output buffers of the stated lengths.
        let s = unsafe {
            NCryptDecrypt(
                key.0,
                sealed.as_ptr(),
                sealed.len() as u32,
                (&pad as *const BCRYPT_OAEP_PADDING_INFO).cast(),
                out.as_mut_ptr(),
                out.len() as u32,
                &mut len,
                NCRYPT_PAD_OAEP_FLAG,
            )
        };
        if s != 0 {
            wipe(&mut out);
            return Err(KeyRootError::Unseal);
        }
        let key_bytes = out[..len as usize].to_vec();
        wipe(&mut out);
        Ok(key_bytes)
    }

    fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: bytes.len() as u32,
            pbData: bytes.as_ptr() as *mut u8,
        }
    }

    /// Copy DPAPI's output out and free it (wiping it first).
    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        // SAFETY: DPAPI allocated `cbData` bytes at `pbData` with LocalAlloc.
        let slice = unsafe { std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize) };
        let v = slice.to_vec();
        wipe(slice);
        // SAFETY: freed once, with the allocator DPAPI used.
        unsafe { LocalFree(out.pbData.cast()) };
        v
    }

    pub(super) fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, KeyRootError> {
        let input = blob(plain);
        let entropy = blob(DPAPI_ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        // SAFETY: input blobs point at live slices; DPAPI only reads them.
        let ok = unsafe {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(KeyRootError::PlatformUnavailable {
                detail: format!("DPAPI could not seal: {}", std::io::Error::last_os_error()),
            });
        }
        Ok(take(out))
    }

    pub(super) fn dpapi_unprotect(sealed: &[u8]) -> Result<Vec<u8>, KeyRootError> {
        if sealed.is_empty() {
            return Err(KeyRootError::Malformed {
                detail: "an empty sealed value".into(),
            });
        }
        let input = blob(sealed);
        let entropy = blob(DPAPI_ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        // SAFETY: as in `dpapi_protect`.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(KeyRootError::Unseal);
        }
        Ok(take(out))
    }
}

#[cfg(not(windows))]
mod platform {
    //! Off Windows (a `cargo check` elsewhere): no key root at all.

    use midgard_client_ffi::KeyRootError;

    fn none() -> KeyRootError {
        KeyRootError::PlatformUnavailable {
            detail: "the Windows key root runs on Windows only".into(),
        }
    }

    pub(super) fn tpm_key() -> Result<(), KeyRootError> {
        Err(none())
    }
    pub(super) fn tpm_delete() -> Result<(), KeyRootError> {
        Err(none())
    }
    pub(super) fn tpm_encrypt(_: &[u8]) -> Result<Vec<u8>, KeyRootError> {
        Err(none())
    }
    pub(super) fn tpm_decrypt(_: &[u8]) -> Result<Vec<u8>, KeyRootError> {
        Err(none())
    }
    pub(super) fn dpapi_protect(_: &[u8]) -> Result<Vec<u8>, KeyRootError> {
        Err(none())
    }
    pub(super) fn dpapi_unprotect(_: &[u8]) -> Result<Vec<u8>, KeyRootError> {
        Err(none())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn key() -> Vec<u8> {
        (0..32u8)
            .map(|i| i.wrapping_mul(7).wrapping_add(3))
            .collect()
    }

    #[test]
    fn dpapi_round_trips_and_refuses_tampering() {
        let root = WindowsKeyRoot::of(Kind::Dpapi);
        assert!(!root.hardware_backed());
        let sealed = root.seal(key()).unwrap();
        assert_ne!(sealed, key(), "sealed is not the key");
        assert_eq!(root.unseal(sealed.clone()).unwrap(), key());
        let mut bad = sealed;
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert!(matches!(root.unseal(bad), Err(KeyRootError::Unseal)));
    }

    #[test]
    fn only_a_32_byte_data_key_is_sealed() {
        let root = WindowsKeyRoot::of(Kind::Dpapi);
        assert!(matches!(
            root.seal(vec![1; 31]),
            Err(KeyRootError::Malformed { .. })
        ));
    }

    /// On a machine with a TPM (as CI's Windows runners and this project's test
    /// machines have), the TPM key round-trips; elsewhere `best()` falls back to DPAPI.
    #[test]
    fn the_best_key_root_round_trips() {
        let root = WindowsKeyRoot::best();
        assert_eq!(root.hardware_backed(), root.kind() == Kind::Tpm);
        let sealed = root.seal(key()).unwrap();
        assert_eq!(root.unseal(sealed.clone()).unwrap(), key());
        if root.kind() == Kind::Tpm {
            assert_eq!(sealed.len(), 256);
            assert!(matches!(
                root.unseal(vec![0; 255]),
                Err(KeyRootError::Malformed { .. })
            ));
            let mut bad = sealed;
            bad[0] ^= 1;
            assert!(matches!(root.unseal(bad), Err(KeyRootError::Unseal)));
        }
    }

    #[test]
    fn the_kind_words_round_trip() {
        for k in [Kind::Tpm, Kind::Dpapi] {
            assert_eq!(Kind::from_word(k.word()), Some(k));
        }
        assert_eq!(Kind::from_word("enclave"), None);
    }
}
