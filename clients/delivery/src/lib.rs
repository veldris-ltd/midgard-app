//! # midgard-client-delivery — verify-before-install, on device
//!
//! Every client artefact is reproducibly built and PQ-signed by Bifrost; the client
//! **verifies the signature before it installs or updates**, and fails closed on a
//! tampered or unsigned artefact. `[FR-C-7]` `[AC-C-7]` For air-gapped deployments
//! the client installs from a **signed offline bundle** with no app-store or
//! internet dependency, verifying it fully offline. `[AC-C-12]`
//!
//! There is no second verifier here (KDD-1): this crate reuses the Bifrost
//! supply-chain trust root — [`bifrost_artefact::verify`] and
//! [`bifrost_bundle::import`] — and adds only the client-shaped install semantics:
//! an update is applied only after verification, and only for the `client`
//! component (a client will not install a model bundle as an app update).
//!
//! ## Anti-rollback (AMN-CRY-007)
//! A valid signature does not make a release current: an older client, signed in its
//! day, verifies as well as the latest. So every install and update is admitted
//! against an [`attest::ReleaseFloor`] after its signature holds: an older version than
//! the floor holds is refused, and so is the same version with different signed
//! content. Bundles carry a signed sequence, and an older bundle than one already
//! imported is refused. The client keeps the floor sealed in its encrypted store
//! ([`seal_floor`] / [`open_floor`]), under a generation the shell keeps, so neither
//! the floor nor its file can be rolled back either. `[AC-C-7]` `[AC-C-12]`

#![forbid(unsafe_code)]

mod error;
pub use error::DeliveryError;

/// The component name client app artefacts carry in their Bifrost manifest.
pub const CLIENT_COMPONENT: &str = "client";

/// A verified, installable artefact reference. Produced only after the signature
/// verifies — its existence is the proof that install/update is safe. `[AC-C-7]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledArtefact {
    /// Artefact id.
    pub id: String,
    /// Version.
    pub version: String,
    /// Component (always [`CLIENT_COMPONENT`] for an installed client).
    pub component: String,
    /// The verified payload digest.
    pub payload_sha256: [u8; 32],
}

#[cfg(feature = "backend-fips")]
mod verified {
    use super::{DeliveryError, InstalledArtefact, CLIENT_COMPONENT};
    use attest::{ReleaseFloor, ReleaseVersion};
    use bifrost_artefact::SignedArtefact;
    use bifrost_bundle::OfflineBundle;
    use pqc_agility::hash::sha256;
    use pqc_agility::VerifyingKey;

    impl InstalledArtefact {
        fn from_artefact(a: &SignedArtefact) -> Self {
            Self {
                id: a.manifest.id.clone(),
                version: a.manifest.version.clone(),
                component: a.manifest.component.clone(),
                payload_sha256: a.manifest.payload_sha256,
            }
        }
    }

    /// The digest the floor records for an artefact: its signed manifest, which binds
    /// the payload and SBOM digests.
    fn signed_digest(a: &SignedArtefact) -> [u8; 32] {
        sha256(&a.manifest.encode())
    }

    /// Verify a signed artefact (payload, SBOM, signature) and that it is a client.
    fn verify_client(
        trust_key: &VerifyingKey,
        artefact: &SignedArtefact,
    ) -> Result<(), DeliveryError> {
        bifrost_artefact::verify(trust_key, artefact).map_err(DeliveryError::Verify)?;
        if artefact.manifest.component != CLIENT_COMPONENT {
            return Err(DeliveryError::WrongComponent {
                expected: CLIENT_COMPONENT.to_string(),
                actual: artefact.manifest.component.clone(),
            });
        }
        Ok(())
    }

    /// Verify a signed artefact against the pinned release key, admit it against the
    /// release floor and install it. Fails closed on a tampered payload/SBOM or a bad
    /// signature, refuses an artefact that is not the `client` component, and refuses an
    /// older version than the floor holds or the same version with different signed
    /// content. The floor rises only once every check has passed. This is the gate every
    /// install and update passes through. `[FR-C-7]` `[AC-C-7]` (AMN-CRY-007)
    pub fn verify_and_install(
        trust_key: &VerifyingKey,
        artefact: &SignedArtefact,
        floor: &mut ReleaseFloor,
    ) -> Result<InstalledArtefact, DeliveryError> {
        // 1. Supply-chain verification, and 2. a client installs only client artefacts.
        verify_client(trust_key, artefact)?;
        // 3. Anti-rollback, decided only now that the version label is signed.
        floor
            .admit(
                &artefact.manifest.id,
                &artefact.manifest.version,
                &signed_digest(artefact),
            )
            .map_err(DeliveryError::Rollback)?;
        Ok(InstalledArtefact::from_artefact(artefact))
    }

    /// Apply an update: verify the new artefact, confirm it targets the same artefact
    /// id as what is installed, and that it is newer than what is installed (or the
    /// installed release itself again), then admit it against the floor. A downgrade, a
    /// cross-artefact swap, and the installed version with a different payload are all
    /// refused. `[FR-C-7]` `[AC-C-7]` (AMN-CRY-007)
    pub fn verify_and_update(
        trust_key: &VerifyingKey,
        current: &InstalledArtefact,
        artefact: &SignedArtefact,
        floor: &mut ReleaseFloor,
    ) -> Result<InstalledArtefact, DeliveryError> {
        verify_client(trust_key, artefact)?;
        if artefact.manifest.id != current.id {
            return Err(DeliveryError::WrongArtefact {
                expected: current.id.clone(),
                actual: artefact.manifest.id.clone(),
            });
        }
        // Against what is installed, as well as against the floor: a floor that was
        // lost or never kept must not let an update go backwards.
        let rollback = |e: String| {
            DeliveryError::Rollback(attest::RollbackError::Unversioned {
                id: current.id.clone(),
                reason: e,
            })
        };
        let next = ReleaseVersion::parse(&artefact.manifest.version).map_err(rollback)?;
        let installed = ReleaseVersion::parse(&current.version).map_err(rollback)?;
        if next < installed {
            return Err(DeliveryError::Rollback(attest::RollbackError::Older {
                id: current.id.clone(),
                version: artefact.manifest.version.clone(),
                floor: current.version.clone(),
            }));
        }
        if next == installed && artefact.manifest.payload_sha256 != current.payload_sha256 {
            return Err(DeliveryError::Rollback(attest::RollbackError::Conflict {
                id: current.id.clone(),
                version: artefact.manifest.version.clone(),
            }));
        }
        verify_and_install(trust_key, artefact, floor)
    }

    /// Install from a signed offline bundle at an air-gapped site — **fully offline**,
    /// no app-store or internet dependency. Verifies the bundle signature, the
    /// manifest-to-contents match, and every contained artefact; refuses a bundle older
    /// than one already imported (its signed sequence, [`bifrost_bundle::import_with_floor`]);
    /// then returns only the **client** artefacts, each admitted against the floor.
    /// Anything else the bundle carries (a model, a service) is not installable here
    /// and is left out; a bundle with no client artefact is refused. `[AC-C-12]`
    /// (AMN-CRY-007)
    pub fn install_from_bundle(
        trust_key: &VerifyingKey,
        bundle: &OfflineBundle,
        floor: &mut ReleaseFloor,
    ) -> Result<Vec<InstalledArtefact>, DeliveryError> {
        // Check every artefact's floor on a copy first, so a bundle that would be
        // refused part-way moves nothing.
        let mut trial = floor.clone_in_memory();
        bifrost_bundle::import_with_floor(trust_key, bundle, &mut trial)
            .map_err(DeliveryError::Bundle)?;
        let clients: Vec<&SignedArtefact> = bundle
            .artefacts
            .iter()
            .filter(|a| a.manifest.component == CLIENT_COMPONENT)
            .collect();
        if clients.is_empty() {
            return Err(DeliveryError::WrongComponent {
                expected: CLIENT_COMPONENT.to_string(),
                actual: "no client artefact in the bundle".to_string(),
            });
        }
        for a in &clients {
            trial
                .admit(&a.manifest.id, &a.manifest.version, &signed_digest(a))
                .map_err(DeliveryError::Rollback)?;
        }
        // Everything passed: now raise the real floor (persisted, if it is a file).
        bifrost_bundle::admit_bundle(floor, &bundle.manifest).map_err(DeliveryError::Bundle)?;
        let mut installed = Vec::with_capacity(clients.len());
        for a in clients {
            floor
                .admit(&a.manifest.id, &a.manifest.version, &signed_digest(a))
                .map_err(DeliveryError::Rollback)?;
            installed.push(InstalledArtefact::from_artefact(a));
        }
        Ok(installed)
    }

    /// The `purpose` the release floor is sealed under in the client store.
    pub const FLOOR_PURPOSE: &str = "midgard-client-delivery/release-floor/v1";

    /// Seal the release floor into the client's encrypted store under its device root,
    /// with `generation` (which the shell keeps and raises on every write), so the file
    /// can be neither read nor rolled back at rest. `[AC-C-2]` (AMN-CRY-007)
    pub fn seal_floor<R: kms::TrustRoot + midgard_client_keystore::Keystore>(
        store: &midgard_client_store::LocalStore<R>,
        floor: &ReleaseFloor,
        generation: u64,
        rng: &mut dyn pqc_agility::Rng,
    ) -> Result<Vec<u8>, DeliveryError> {
        store
            .seal_device_blob(FLOOR_PURPOSE, generation, floor.to_text().as_bytes(), rng)
            .map_err(|e| DeliveryError::FloorStore(e.to_string()))
    }

    /// Open a floor [`seal_floor`] sealed, refusing one whose generation is below
    /// `min_generation` (a rolled-back copy) or that does not read back exactly.
    /// `[AC-C-2]` (AMN-CRY-007)
    pub fn open_floor<R: kms::TrustRoot + midgard_client_keystore::Keystore>(
        store: &midgard_client_store::LocalStore<R>,
        file: &[u8],
        min_generation: u64,
    ) -> Result<(u64, ReleaseFloor), DeliveryError> {
        let (generation, bytes) = store
            .open_device_blob(FLOOR_PURPOSE, min_generation, file)
            .map_err(|e| DeliveryError::FloorStore(e.to_string()))?;
        let text =
            String::from_utf8(bytes).map_err(|_| DeliveryError::FloorStore("not UTF-8".into()))?;
        let floor = ReleaseFloor::from_text(&text).map_err(DeliveryError::Rollback)?;
        Ok((generation, floor))
    }
}

#[cfg(feature = "backend-fips")]
pub use verified::{
    install_from_bundle, open_floor, seal_floor, verify_and_install, verify_and_update,
    FLOOR_PURPOSE,
};
