//! The host's files, under the app's local data folder: the sealed keys, which key
//! root sealed them, and each persona's sealed state file with the generation kept for
//! it. The Windows counterpart of the Apple apps' `PersonaStateStore` and Keychain
//! items. `[FR-C-2]` `[FR-C-4]` `[AC-C-13]` `[RF-CL-5]`
//!
//! The core seals the keys and the state files; the host keeps them. What the Apple
//! apps keep in the Keychain (the key root kind and the kept generations, which the
//! rollback check rests on) is kept here sealed with DPAPI for this Windows user and
//! app, so it cannot be edited or copied in from elsewhere without failing to open.
//! Every write goes to a temporary file first and is then renamed into place.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use midgard_client_ffi::SealedKeys;

use crate::key_root::{protect, unprotect, Kind};

/// What went wrong with a file.
#[derive(Debug)]
pub enum StoreError {
    /// Reading or writing failed.
    Io(io::Error),
    /// The file exists but is not what this app wrote (does not open, or is malformed).
    Unreadable(&'static str),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "{e}"),
            StoreError::Unreadable(what) => write!(f, "the {what} file does not open"),
        }
    }
}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

/// The app's files.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// The store in `dir`, made if missing.
    pub fn open(dir: &Path) -> Result<Self, StoreError> {
        fs::create_dir_all(dir.join("state"))?;
        Ok(Store {
            dir: dir.to_path_buf(),
        })
    }

    /// Reset this device: delete every file this store keeps (the sealed keys, the key
    /// root's record, each persona's state and generation, the imported data, the feeds,
    /// the remembered address, the invitation's dismissal), as the Mac app's
    /// `store.reset()`. Only the store's own files: WebView2 keeps its profile in the
    /// same folder, open while the app runs. Every file is tried; the first error is
    /// reported.
    pub fn reset(&self) -> Result<(), StoreError> {
        let mut first = None;
        let mut gone = |r: Result<(), StoreError>| {
            if let Err(e) = r {
                first.get_or_insert(e);
            }
        };
        for name in [
            "sign-in.json",
            "user-data.sealed",
            "user-data.generation",
            "feeds.json",
            "invite-dismissed",
            "keys.sealed",
            "key-root.sealed",
        ] {
            gone(remove_if_present(&self.dir.join(name)));
        }
        let state = self.dir.join("state");
        match fs::remove_dir_all(&state) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => gone(Err(e.into())),
        }
        gone(fs::create_dir_all(&state).map_err(Into::into));
        first.map_or(Ok(()), Err)
    }

    fn sign_in_path(&self) -> PathBuf {
        self.dir.join("sign-in.json")
    }

    /// The server address and username last signed in with, to fill the sign-in form
    /// (the Mac app's `mg-signin-address` and `mg-signin-username`). Never a password
    /// or a token.
    pub fn remembered(&self) -> (String, String) {
        let Ok(Some(b)) = read_if_present(&self.sign_in_path()) else {
            return (String::new(), String::new());
        };
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or_default();
        let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        (text("address"), text("username"))
    }

    /// Keep the address and username of a successful sign-in.
    pub fn remember(&self, address: &str, username: &str) -> Result<(), StoreError> {
        let v = serde_json::json!({ "address": address, "username": username });
        write_atomic(&self.sign_in_path(), v.to_string().as_bytes())
    }

    fn user_data_path(&self) -> PathBuf {
        self.dir.join("user-data.sealed")
    }

    fn user_data_generation_path(&self) -> PathBuf {
        self.dir.join("user-data.generation")
    }

    fn feeds_path(&self) -> PathBuf {
        self.dir.join("feeds.json")
    }

    // ---- Your Data: the imported data's sealed copy, and the feeds ---------------

    /// The kept generation of the imported data (0 if none): what the sealed copy must
    /// be at least, so one put back from before is refused as a rollback.
    pub fn user_data_generation(&self) -> Result<u64, StoreError> {
        let Some(blob) = read_if_present(&self.user_data_generation_path())? else {
            return Ok(0);
        };
        let plain = unprotect(&blob).map_err(|_| StoreError::Unreadable("user-data generation"))?;
        let bytes: [u8; 8] = plain
            .as_slice()
            .try_into()
            .map_err(|_| StoreError::Unreadable("user-data generation"))?;
        Ok(u64::from_le_bytes(bytes))
    }

    /// Keep `generation`, never lowering the kept one.
    pub fn keep_user_data_generation(&self, generation: u64) -> Result<(), StoreError> {
        let kept = self.user_data_generation()?;
        if generation <= kept {
            return Ok(());
        }
        let sealed = protect(&generation.to_le_bytes())
            .map_err(|_| StoreError::Unreadable("user-data generation"))?;
        write_atomic(&self.user_data_generation_path(), &sealed)
    }

    /// The imported data's sealed copy (sealed by the core), if any.
    pub fn load_user_data(&self) -> Result<Option<Vec<u8>>, StoreError> {
        read_if_present(&self.user_data_path())
    }

    /// Keep the sealed copy (then, the caller keeps its generation).
    pub fn save_user_data(&self, sealed: &[u8]) -> Result<(), StoreError> {
        write_atomic(&self.user_data_path(), sealed)
    }

    /// Delete the sealed copy.
    pub fn discard_user_data(&self) -> Result<(), StoreError> {
        remove_if_present(&self.user_data_path())
    }

    /// Whether the user dismissed the sample-workspace invitation (the Mac app's
    /// `MidgardSampleInviteDismissed`).
    pub fn invite_dismissed(&self) -> bool {
        self.dir.join("invite-dismissed").exists()
    }

    /// Remember the dismissal.
    pub fn dismiss_invite(&self) -> Result<(), StoreError> {
        write_atomic(&self.dir.join("invite-dismissed"), b"1")
    }

    /// The feeds the user added (the Mac app's `mg-user-feeds`), as JSON: names,
    /// addresses and intervals, nothing secret.
    pub fn feeds(&self) -> String {
        match read_if_present(&self.feeds_path()) {
            Ok(Some(b)) => String::from_utf8(b).unwrap_or_else(|_| "[]".into()),
            _ => "[]".into(),
        }
    }

    /// Keep the feeds.
    pub fn save_feeds(&self, json: &str) -> Result<(), StoreError> {
        write_atomic(&self.feeds_path(), json.as_bytes())
    }

    fn keys_path(&self) -> PathBuf {
        self.dir.join("keys.sealed")
    }

    fn kind_path(&self) -> PathBuf {
        self.dir.join("key-root.sealed")
    }

    /// A persona id as a file name: hex, so no id can name another path.
    pub(crate) fn persona_stem(persona: &str) -> String {
        use std::fmt::Write;
        persona.bytes().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
    }

    fn state_path(&self, persona: &str) -> PathBuf {
        self.dir
            .join("state")
            .join(format!("{}.state", Self::persona_stem(persona)))
    }

    fn generation_path(&self, persona: &str) -> PathBuf {
        self.dir
            .join("state")
            .join(format!("{}.generation", Self::persona_stem(persona)))
    }

    // ---- the key root kind and the sealed keys ------------------------------------

    /// The key root the keys were sealed with, if enrolled.
    pub fn kind(&self) -> Result<Option<Kind>, StoreError> {
        let Some(blob) = read_if_present(&self.kind_path())? else {
            return Ok(None);
        };
        let word = unprotect(&blob).map_err(|_| StoreError::Unreadable("key root"))?;
        let word = String::from_utf8(word).map_err(|_| StoreError::Unreadable("key root"))?;
        Kind::from_word(&word)
            .map(Some)
            .ok_or(StoreError::Unreadable("key root"))
    }

    /// Record the kind, then the keys: keys saved without their kind would be refused.
    pub fn save_enrolment(&self, kind: Kind, keys: &SealedKeys) -> Result<(), StoreError> {
        let word =
            protect(kind.word().as_bytes()).map_err(|_| StoreError::Unreadable("key root"))?;
        write_atomic(&self.kind_path(), &word)?;
        let mut plain = Vec::with_capacity(8 + keys.root.len() + keys.device_audit.len());
        put(&mut plain, &keys.root);
        put(&mut plain, &keys.device_audit);
        let sealed = protect(&plain).map_err(|_| StoreError::Unreadable("keys"))?;
        write_atomic(&self.keys_path(), &sealed)
    }

    /// The sealed keys, if enrolled.
    pub fn keys(&self) -> Result<Option<SealedKeys>, StoreError> {
        let Some(blob) = read_if_present(&self.keys_path())? else {
            return Ok(None);
        };
        let plain = unprotect(&blob).map_err(|_| StoreError::Unreadable("keys"))?;
        let mut rest = plain.as_slice();
        let root = take(&mut rest).ok_or(StoreError::Unreadable("keys"))?;
        let device_audit = take(&mut rest).ok_or(StoreError::Unreadable("keys"))?;
        if !rest.is_empty() {
            return Err(StoreError::Unreadable("keys"));
        }
        Ok(Some(SealedKeys { root, device_audit }))
    }

    // ---- each persona's state ------------------------------------------------------

    /// The generation kept for `persona` (0 if none yet).
    pub fn min_generation(&self, persona: &str) -> Result<u64, StoreError> {
        let Some(blob) = read_if_present(&self.generation_path(persona))? else {
            return Ok(0);
        };
        let plain = unprotect(&blob).map_err(|_| StoreError::Unreadable("generation"))?;
        let bytes: [u8; 8] = plain
            .as_slice()
            .try_into()
            .map_err(|_| StoreError::Unreadable("generation"))?;
        Ok(u64::from_le_bytes(bytes))
    }

    /// `persona`'s sealed state file, if any.
    pub fn load_state(&self, persona: &str) -> Result<Option<Vec<u8>>, StoreError> {
        read_if_present(&self.state_path(persona))
    }

    /// Save `persona`'s state: the file first, then its generation, so a crash between
    /// the two leaves a file newer than the kept generation, never older.
    pub fn save_state(
        &self,
        persona: &str,
        file: &[u8],
        generation: u64,
    ) -> Result<(), StoreError> {
        write_atomic(&self.state_path(persona), file)?;
        let sealed =
            protect(&generation.to_le_bytes()).map_err(|_| StoreError::Unreadable("generation"))?;
        write_atomic(&self.generation_path(persona), &sealed)
    }

    /// Delete `persona`'s state file (it did not open, or was a rollback). The kept
    /// generation stays.
    pub fn discard_state(&self, persona: &str) -> Result<(), StoreError> {
        remove_if_present(&self.state_path(persona))
    }
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn take(rest: &mut &[u8]) -> Option<Vec<u8>> {
    if rest.len() < 4 {
        return None;
    }
    let (len, tail) = rest.split_at(4);
    let len = u32::from_le_bytes(len.try_into().ok()?) as usize;
    if tail.len() < len {
        return None;
    }
    let (value, tail) = tail.split_at(len);
    *rest = tail;
    Some(value.to_vec())
}

fn read_if_present(path: &Path) -> Result<Option<Vec<u8>>, StoreError> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn remove_if_present(path: &Path) -> Result<(), StoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Write `bytes` to a temporary file beside `path`, flush it, then rename it over
/// `path` (`MoveFileExW` with replace on Windows).
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn temp() -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "midgard-store-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        (Store::open(&dir).unwrap(), dir)
    }

    #[test]
    fn the_user_data_generation_only_rises_and_the_copy_and_feeds_keep() {
        let (s, dir) = temp();
        assert_eq!(s.user_data_generation().unwrap(), 0);
        assert!(s.load_user_data().unwrap().is_none());
        s.save_user_data(b"sealed").unwrap();
        s.keep_user_data_generation(3).unwrap();
        s.keep_user_data_generation(2).unwrap();
        assert_eq!(s.user_data_generation().unwrap(), 3, "never lowered");
        assert_eq!(s.load_user_data().unwrap().unwrap(), b"sealed");
        s.discard_user_data().unwrap();
        assert!(s.load_user_data().unwrap().is_none());
        assert_eq!(s.user_data_generation().unwrap(), 3, "outlives the copy");
        assert_eq!(s.feeds(), "[]");
        s.save_feeds(r#"[{"id":"a"}]"#).unwrap();
        assert_eq!(s.feeds(), r#"[{"id":"a"}]"#);
        assert!(!s.invite_dismissed());
        s.dismiss_invite().unwrap();
        assert!(s.invite_dismissed());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enrolment_round_trips_and_is_absent_before() {
        let (s, dir) = temp();
        assert!(s.keys().unwrap().is_none());
        assert!(s.kind().unwrap().is_none());
        let keys = SealedKeys {
            root: vec![1, 2, 3],
            device_audit: vec![9; 40],
        };
        s.save_enrolment(Kind::Dpapi, &keys).unwrap();
        assert_eq!(s.kind().unwrap(), Some(Kind::Dpapi));
        let back = s.keys().unwrap().unwrap();
        assert_eq!(
            (back.root, back.device_audit),
            (keys.root, keys.device_audit)
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_kept_generation_that_was_edited_does_not_open() {
        let (s, dir) = temp();
        assert_eq!(s.min_generation("k.rao").unwrap(), 0);
        s.save_state("k.rao", b"sealed", 7).unwrap();
        assert_eq!(s.min_generation("k.rao").unwrap(), 7);
        assert_eq!(
            s.load_state("k.rao").unwrap().as_deref(),
            Some(&b"sealed"[..])
        );
        let g = s.generation_path("k.rao");
        let mut blob = fs::read(&g).unwrap();
        let n = blob.len() - 1;
        blob[n] ^= 1;
        fs::write(&g, blob).unwrap();
        assert!(matches!(
            s.min_generation("k.rao"),
            Err(StoreError::Unreadable(_))
        ));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn persona_ids_cannot_name_another_path() {
        let (s, dir) = temp();
        let p = s.state_path("../../escape");
        assert!(p.starts_with(dir.join("state")));
        assert!(!p.to_string_lossy().contains(".."));
        fs::remove_dir_all(dir).ok();
    }
}
