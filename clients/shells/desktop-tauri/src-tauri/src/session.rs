//! The session's steps over the core, its sealed files and the platform key, in the
//! order they must happen: the Windows port of the Apple apps' `SessionController`.
//! Every call holds one lock, so a file write and the core call it follows cannot
//! interleave with another command. `[FR-C-1]` `[FR-C-4]` `[FR-C-9]` `[AC-C-13]`
//! `[RF-CL-5]`

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use midgard_client_ffi::{
    ActionInput, ActionStatus, ClientConfig, ClientError, CollectionInfo, DataSourceKind,
    DeviceInfo, JsonRow, MidgardClient, PersonaInfo, SessionInfo, SourceChoice, StatusChips,
    SyncReport,
};

use crate::key_root::{Kind, WindowsKeyRoot};
use crate::store::{Store, StoreError};

/// What happened to a persona's saved state at sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOutcome {
    /// No file for this persona: the cache starts empty and reads fetch.
    Fresh,
    /// Restored.
    Restored {
        /// Cached rows and indexes kept.
        kept: u32,
        /// Queued changes in it could not be read at this clearance and are lost.
        pending_dropped: bool,
    },
    /// The file was older than the newest kept for this persona (a rollback): deleted.
    DiscardedStale,
    /// The file did not open or parse: deleted.
    DiscardedUnreadable,
}

/// Why a step failed, for the window.
#[derive(Debug)]
pub enum Failure {
    /// The core refused or failed.
    Client(ClientError),
    /// A file of the host's could not be read or written.
    Store(StoreError),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Client(e) => write!(f, "{e}"),
            Failure::Store(e) => write!(f, "{e}"),
        }
    }
}

impl From<ClientError> for Failure {
    fn from(e: ClientError) -> Self {
        Failure::Client(e)
    }
}

impl From<StoreError> for Failure {
    fn from(e: StoreError) -> Self {
        Failure::Store(e)
    }
}

/// The client, its files and the key root it was made with.
pub struct Session {
    inner: Mutex<Inner>,
    /// Collections read so far: the start check (`--smoke`) watches it rise as each
    /// console page reads through the core.
    reads: AtomicUsize,
}

struct Inner {
    client: Arc<MidgardClient>,
    store: Store,
    kind: Kind,
}

impl Session {
    /// Open the session over the app's data folder: the key root is the one recorded at
    /// enrolment, or the best this machine offers if not enrolled yet. The data source
    /// is the release's own sample data, as on the Apple apps.
    pub fn open(data_dir: &Path, device: DeviceInfo) -> Result<Self, Failure> {
        let store = Store::open(data_dir)?;
        let root = match store.kind()? {
            Some(kind) => WindowsKeyRoot::of(kind),
            None => WindowsKeyRoot::best(),
        };
        let kind = root.kind();
        let config = ClientConfig {
            source: SourceChoice::Sample,
            replica_id: "windows".into(),
            device,
        };
        let client = MidgardClient::new(config, Arc::new(root))?;
        Ok(Session {
            inner: Mutex::new(Inner {
                client,
                store,
                kind,
            }),
            reads: AtomicUsize::new(0),
        })
    }

    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| {
            self.inner.clear_poison();
            p.into_inner()
        })
    }

    /// How many collections have been read since the app started.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// The key root in use.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn key_root(&self) -> Kind {
        self.lock_inner().kind
    }

    /// What the client runs on.
    pub fn data_source(&self) -> DataSourceKind {
        self.lock_inner().client.data_source_kind()
    }

    /// The personas to sign in as.
    pub fn personas(&self) -> Vec<PersonaInfo> {
        self.lock_inner().client.personas()
    }

    /// The collections the source serves.
    pub fn collections(&self) -> Vec<CollectionInfo> {
        self.lock_inner().client.collections()
    }

    /// Unlock as `persona` (enrolling first on first use), then load that persona's
    /// state file. If the state cannot be restored safely, the client is locked again.
    pub fn sign_in(&self, persona: &str) -> Result<(SessionInfo, RestoreOutcome), Failure> {
        let me = self.lock_inner();
        let keys = match me.store.keys()? {
            Some(keys) => keys,
            None => {
                let keys = me.client.enrol()?;
                me.store.save_enrolment(me.kind, &keys)?;
                keys
            }
        };
        let info = me.client.unlock(keys, persona.to_string())?;
        let outcome = match me.restore(persona) {
            Ok(o) => o,
            Err(e) => {
                let _ = me.client.lock();
                return Err(e);
            }
        };
        let info = match me.client.status_chips() {
            Ok(chips) => SessionInfo {
                persona: info.persona,
                chips,
            },
            Err(_) => info,
        };
        Ok((info, outcome))
    }

    /// Save the current persona, switch (refused while changes are unsent), then load
    /// the new persona's file.
    pub fn switch_persona(&self, persona: &str) -> Result<(SessionInfo, RestoreOutcome), Failure> {
        let me = self.lock_inner();
        me.persist()?;
        let info = me.client.switch_persona(persona.to_string())?;
        let outcome = match me.restore(persona) {
            Ok(o) => o,
            Err(e) => {
                let _ = me.client.lock();
                return Err(e);
            }
        };
        let info = match me.client.status_chips() {
            Ok(chips) => SessionInfo {
                persona: info.persona,
                chips,
            },
            Err(_) => info,
        };
        Ok((info, outcome))
    }

    /// Save, then lock. A failed save does not keep the session open.
    pub fn lock(&self) -> Result<(), Failure> {
        let me = self.lock_inner();
        if me.client.is_locked() {
            return Ok(());
        }
        let saved = me.persist();
        me.client.lock()?;
        saved
    }

    /// The signed-in persona, or `None` when locked.
    pub fn persona(&self) -> Option<PersonaInfo> {
        let me = self.lock_inner();
        if me.client.is_locked() {
            return None;
        }
        me.client.session_persona().ok()
    }

    /// Whether the client is locked.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_locked(&self) -> bool {
        self.lock_inner().client.is_locked()
    }

    /// The status row's chips.
    pub fn status(&self) -> Result<StatusChips, Failure> {
        Ok(self.lock_inner().client.status_chips()?)
    }

    /// Go offline (or back online), as the status row's switch does.
    pub fn set_offline(&self, offline: bool) -> Result<StatusChips, Failure> {
        Ok(self.lock_inner().client.set_offline(offline)?)
    }

    /// Send the queue and merge; then save.
    pub fn sync_now(&self) -> Result<SyncReport, Failure> {
        let me = self.lock_inner();
        let report = me.client.sync_now()?;
        me.persist()?;
        Ok(report)
    }

    /// A collection's rows as JSON (cached by the core as it reads them); then save.
    pub fn rows(&self, collection: &str) -> Result<Vec<JsonRow>, Failure> {
        let me = self.lock_inner();
        let rows = me.client.collection_json(collection.to_string())?;
        me.persist()?;
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(rows)
    }

    /// Queue an action; then save. Its id and the chips after it.
    pub fn request_action(&self, action: ActionInput) -> Result<(String, StatusChips), Failure> {
        let me = self.lock_inner();
        let id = me.client.request_action(action)?;
        me.persist()?;
        Ok((id, me.client.status_chips()?))
    }

    /// Where a queued action stands.
    pub fn action_status(&self, id: &str) -> Result<ActionStatus, Failure> {
        Ok(self.lock_inner().client.action_status(id.to_string())?)
    }
}

impl Inner {
    /// Load `persona`'s file with the generation kept for it. On `Stale` or any other
    /// import error the file is deleted (the next read refetches); the generation
    /// stays. With no file but a kept generation, the core is still told it, so its
    /// next export is numbered above every file seen. An unreadable kept generation
    /// imports nothing.
    fn restore(&self, persona: &str) -> Result<RestoreOutcome, Failure> {
        let minimum = self.store.min_generation(persona)?;
        let Some(file) = self.store.load_state(persona)? else {
            if minimum > 0 {
                let _ = self.client.import_state(Vec::new(), minimum);
            }
            return Ok(RestoreOutcome::Fresh);
        };
        match self.client.import_state(file, minimum) {
            Ok(r) => Ok(RestoreOutcome::Restored {
                kept: r.kept,
                pending_dropped: r.pending_dropped,
            }),
            Err(e) => {
                let _ = self.store.discard_state(persona);
                Ok(match e {
                    ClientError::Stale { .. } => RestoreOutcome::DiscardedStale,
                    _ => RestoreOutcome::DiscardedUnreadable,
                })
            }
        }
    }

    /// Export the signed-in persona's state: the file first, then its generation.
    fn persist(&self) -> Result<(), Failure> {
        let persona = self.client.session_persona()?;
        let state = self.client.export_state()?;
        self.store
            .save_state(&persona.id, &state.file, state.generation)?;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn temp_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "midgard-session-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn device() -> DeviceInfo {
        DeviceInfo {
            ram_mb: 16384,
            has_accelerator: false,
        }
    }

    /// The whole W1 journey over the release's sample data: enrol on first sign-in,
    /// read every collection, queue and sync an action, lock, sign in again and find
    /// the state restored. [AC-RF-CL-5a] [FR-C-4]
    #[test]
    fn enrol_read_act_lock_and_restore() {
        let dir = temp_dir();
        let s = Session::open(&dir, device()).unwrap();
        assert_eq!(s.data_source(), DataSourceKind::Sample);
        let persona = s.personas()[0].id.clone();
        let (info, outcome) = s.sign_in(&persona).unwrap();
        assert_eq!(info.persona.id, persona);
        assert_eq!(outcome, RestoreOutcome::Fresh);
        assert_eq!(
            info.chips.custody.hardware_wrapped,
            s.key_root() == Kind::Tpm,
            "the custody chip tells the truth about the key root"
        );
        let mut shown = 0;
        for c in s.collections() {
            let rows = s.rows(&c.name).unwrap();
            shown += rows.iter().filter(|r| r.json.is_some()).count();
        }
        assert!(shown > 100, "the sample workspace has rows: {shown}");
        s.lock().unwrap();
        assert!(s.is_locked());

        // A second start over the same folder: the same key root, the keys open, and
        // the persona's state comes back.
        drop(s);
        let s = Session::open(&dir, device()).unwrap();
        let (_, outcome) = s.sign_in(&persona).unwrap();
        assert!(
            matches!(outcome, RestoreOutcome::Restored { kept, .. } if kept > 0),
            "{outcome:?}"
        );
        s.lock().unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    /// Every collection the consoles' core gateways read (`sdk/ts/src/core/gateways.ts`,
    /// `READS`) is one the core serves: the sample's, and the three it makes at run
    /// time, which the SDK's test cannot see. [RF-CL-5] [AC-C-13]
    #[test]
    fn the_collections_the_consoles_read_are_served() {
        let dir = temp_dir();
        let s = Session::open(&dir, device()).unwrap();
        let served: Vec<String> = s.collections().into_iter().map(|c| c.name).collect();
        let gateways = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../sdk/ts/src/core/gateways.ts"),
        )
        .unwrap();
        let reads = &gateways[gateways.find("export const READS").unwrap()..];
        let reads = &reads[..reads.find("];").unwrap()];
        let mut n = 0;
        for name in reads.split('\'').skip(1).step_by(2) {
            n += 1;
            assert!(served.iter().any(|c| c == name), "the core serves {name}");
        }
        assert!(n > 40, "READS was found and read: {n}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn an_older_state_file_put_back_is_refused_as_a_rollback() {
        let dir = temp_dir();
        let s = Session::open(&dir, device()).unwrap();
        let persona = s.personas()[0].id.clone();
        s.sign_in(&persona).unwrap();
        let first = s.collections()[0].name.clone();
        s.rows(&first).unwrap();
        s.lock().unwrap();
        let store = Store::open(&dir).unwrap();
        let old = store.load_state(&persona).unwrap().unwrap();

        s.sign_in(&persona).unwrap();
        s.rows(&first).unwrap();
        s.lock().unwrap();
        std::fs::write(store_state_path(&dir, &persona), old).unwrap();

        let (_, outcome) = s.sign_in(&persona).unwrap();
        assert_eq!(outcome, RestoreOutcome::DiscardedStale);
        s.lock().unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    fn store_state_path(dir: &Path, persona: &str) -> std::path::PathBuf {
        let stem = Store::persona_stem(persona);
        dir.join("state").join(format!("{stem}.state"))
    }
}
