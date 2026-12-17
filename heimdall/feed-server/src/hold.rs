//! The hold on outgoing orders: one person stops every order leaving Heimdall, and
//! someone else lets them go again. [RF-H-4] [FR-H-5]
//!
//! Stopping is the safe direction, so it takes one person and no second factor.
//! Releasing takes a different person than the one who set the hold. The hold is sealed
//! at rest and survives a restart; a hold file that does not open keeps the service from
//! starting, so a damaged file never reads as "not held". Notes never leave Heimdall and
//! are not held.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use audit_writer::Sealer;
use heimdall_store::StoreError;

const AAD: &[u8] = b"midgard-heimdall-order-hold-v1";

/// Who holds all outgoing orders, if anyone does.
pub struct OrderHold {
    path: PathBuf,
    sealer: Mutex<Box<dyn Sealer>>,
    held_by: Mutex<Option<String>>,
}

impl OrderHold {
    /// Open the hold kept at `path`; absent means never held.
    pub fn open(path: impl AsRef<Path>, sealer: Box<dyn Sealer>) -> Result<Self, StoreError> {
        let path = path.as_ref().to_path_buf();
        let held_by = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(StoreError::Io(e.to_string())),
            Ok(sealed) => {
                let plain = sealer
                    .unseal(AAD, &sealed)
                    .map_err(|e| StoreError::Seal(e.to_string()))?;
                let who = String::from_utf8(plain)
                    .map_err(|_| StoreError::Decode("the hold is not UTF-8".into()))?;
                (!who.is_empty()).then_some(who)
            }
        };
        Ok(Self {
            path,
            sealer: Mutex::new(sealer),
            held_by: Mutex::new(held_by),
        })
    }

    /// Who holds outgoing orders, if anyone does.
    pub fn held_by(&self) -> Option<String> {
        self.held().clone()
    }

    /// Hold every outgoing order for `who`. Holding again keeps the first holder. The
    /// hold counts at once, even if it cannot be saved.
    pub fn hold(&self, who: &str) -> Result<(), StoreError> {
        let mut held = self.held();
        if held.is_none() {
            *held = Some(who.to_string());
        }
        let holder = held.clone().unwrap_or_default();
        self.save(&holder)
    }

    /// Release the hold for `who`, who must not be the one who set it. `Ok(false)` if
    /// they are; releasing what is not held is `Ok(true)`. A release that cannot be
    /// saved does not happen.
    pub fn release(&self, who: &str) -> Result<bool, StoreError> {
        let mut held = self.held();
        match held.as_deref() {
            None => Ok(true),
            Some(h) if h == who => Ok(false),
            Some(_) => {
                self.save("")?;
                *held = None;
                Ok(true)
            }
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.held_by.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, who: &str) -> Result<(), StoreError> {
        let sealed = self
            .sealer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .seal(AAD, who.as_bytes())
            .map_err(|e| StoreError::Seal(e.to_string()))?;
        heimdall_store::atomic_write(&self.path, &sealed)
    }
}
