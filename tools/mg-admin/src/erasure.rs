//! `mg-admin erase object` and `mg-admin retention sweep`: disposal of personal data
//! from a stopped enclosure's state directory. (AMN-SOC-009) [VLD-ANB-MIDGARD-0070]
//! [NFR-PRV-1]
//!
//! Both take the state directory's lock, so they run while the gateway is stopped,
//! like `import`, and need the custody passphrase. Each step is recorded in the
//! governance ledger before it is taken. Erasing a principal is an administration
//! action and goes through the gateway under dual control instead
//! (`mg-admin principal erase`).

use fabric::{Disposal, DurableObjectStore, ObjectStore};
use http_gateway::boot::read_retention;
use http_gateway::retention::sweep;
use http_gateway::state_dir::{StateDir, StateLock, STORE_ID};
use kms::{Kms, KmsSealer};
use pqc_agility::backend::fips::provider as fips_provider;

use attest::{Keystore, RootWrap};

use crate::{open_directory, passphrase, record_admin_event, Failure, Options};

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The audit action an operator's erasure of an object is recorded under.
pub(crate) const OBJECT_ERASED: &str = "ERASE object";

/// The object store, sealed under the audit keystore's custody root.
fn open_store(
    state: &StateDir,
    wrap: &RootWrap,
) -> Result<(DurableObjectStore, Keystore), Failure> {
    let keystore = Keystore::read(&state.audit_keystore(), wrap)
        .map_err(|e| Failure::Run(format!("cannot open the audit keystore: {e}")))?;
    let sealer = KmsSealer::new(Kms::new(fips_provider(), keystore.trust_root()));
    let store = DurableObjectStore::open(state.store(), Box::new(sealer), STORE_ID)
        .map_err(|e| Failure::Run(format!("cannot open the object store: {e}")))?;
    Ok((store, keystore))
}

/// `erase object --state-dir <dir> --id <object> --reference <text>`: erase one object
/// and every link to or from it. Its data key is shredded and the store compacted, so
/// no copy of the store, earlier ones and backups included, yields it again. The
/// ledger records the operator's `--reference` (a request or ticket number), never the
/// object's id. (AMN-SOC-009)
pub(crate) fn erase_object(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let id = o.require("id")?;
    let reference = o.require("reference")?.trim();
    if reference.is_empty() || reference.contains(char::is_control) {
        return Err(Failure::Usage(
            "--reference must name the request, in one line".into(),
        ));
    }
    let _lock = StateLock::acquire(&state, "mg-admin erase").map_err(Failure::Run)?;
    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let (mut store, _) = open_store(&state, &wrap)?;
    if store.get_object(id).is_none() {
        return Err(Failure::Run(format!("there is no object {id:?}")));
    }
    // Audit first: an erasure the ledger cannot record does not happen.
    record_admin_event(
        &state,
        &wrap,
        OBJECT_ERASED,
        &format!("objects:1 reference:{reference}"),
    )?;
    store
        .erase_object(id, Disposal::Erasure)
        .map_err(|e| Failure::Run(format!("the erasure was recorded but failed: {e}")))?;
    Ok(format!(
        "erased {id:?} and its links from {}; its data key is destroyed",
        state.root().display()
    ))
}

/// `retention sweep --state-dir <dir>`: what the gateway's boot does, for an enclosure
/// that seldom restarts: dispose of the objects `retention.json`'s periods have run out
/// for, then compact the object store and the identity directory. (AMN-SOC-009)
pub(crate) fn retention_sweep(o: &Options) -> Result<String, Failure> {
    let state = StateDir::new(o.require("state-dir")?);
    let _lock = StateLock::acquire(&state, "mg-admin retention sweep").map_err(Failure::Run)?;
    let passphrase = passphrase(o)?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let (mut store, audit_keystore) = open_store(&state, &wrap)?;
    let policy = read_retention(&state, &audit_keystore, false).map_err(Failure::Run)?;
    let mut directory = open_directory(&state, &wrap)?;
    let mut failure = None;
    let done = sweep(
        &policy,
        &mut store,
        Some(&mut directory),
        now(),
        &mut |action, resource| {
            record_admin_event(&state, &wrap, action, resource)
                .map(|_| ())
                .map_err(|e| {
                    let why = match &e {
                        Failure::Run(m) | Failure::Usage(m) => m.clone(),
                    };
                    failure = Some(e);
                    why
                })
        },
    );
    match (done, failure) {
        (Ok(done), _) => {
            let disposed: usize = done.disposed.values().sum();
            Ok(format!(
                "disposed of {disposed} object(s) past retention; compaction dropped {} \
                 store and {} directory record(s)",
                done.store_dropped, done.directory_dropped
            ))
        }
        (Err(_), Some(e)) => Err(e),
        (Err(e), None) => Err(Failure::Run(e)),
    }
}
