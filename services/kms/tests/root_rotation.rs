//! AMN-CRY-013 — a data-sealing custody root can be rotated with old data still
//! readable and new data sealed under the new root. A root that keeps its retired
//! predecessors ([`TrustRoot::retired_key_ids`], as `attest::KeystoreRoot` does once
//! `mg-admin keystore rotate-data-root` has run) opens records and verifies journal
//! heads made under them, and seals everything new under itself; without the retired
//! root, the old records do not open. [NFR-PQ-2] [RC-28] [AC-M-4]

use audit_writer::{JournalHead, Sealer};
use kms::{Kms, KmsError, KmsSealer, SealedBlob, SoftwareTrustRoot, TrustRoot};
use pqc_agility::backend::fips::provider as fips_provider;
use pqc_agility::{Ciphertext, Kem, KemPublicKey, OsRng, SharedSecret};

const DOMAIN: &[u8] = b"midgard-test-journal-v1";

fn root(id: &str) -> SoftwareTrustRoot {
    SoftwareTrustRoot::generate(&fips_provider(), id, &mut OsRng).unwrap()
}

/// The current root with its retired predecessors, as a keystore read with its
/// `.retired` directory presents itself.
struct Rotated {
    current: SoftwareTrustRoot,
    retired: Vec<SoftwareTrustRoot>,
}

impl TrustRoot for Rotated {
    fn key_id(&self) -> &str {
        self.current.key_id()
    }
    fn public_key(&self) -> &KemPublicKey {
        self.current.public_key()
    }
    fn unwrap(&self, kem: &dyn Kem, wrapped: &Ciphertext) -> Result<SharedSecret, KmsError> {
        self.current.unwrap(kem, wrapped)
    }
    fn retired_key_ids(&self) -> Vec<String> {
        self.retired
            .iter()
            .map(|r| r.key_id().to_string())
            .collect()
    }
    fn unwrap_for(
        &self,
        key_id: &str,
        kem: &dyn Kem,
        wrapped: &Ciphertext,
    ) -> Result<SharedSecret, KmsError> {
        if key_id == self.current.key_id() {
            return self.current.unwrap(kem, wrapped);
        }
        self.retired
            .iter()
            .find(|r| r.key_id() == key_id)
            .ok_or(KmsError::WrongTrustRoot)?
            .unwrap(kem, wrapped)
    }
}

fn root_id_of(sealed: &[u8]) -> String {
    // `MGS2 || tag(32) || SealedBlob`
    SealedBlob::decode(&sealed[4 + 32..]).unwrap().root_key_id
}

#[test]
fn old_records_and_heads_open_after_rotation_and_new_ones_use_the_new_root() {
    // Without its retired root, a rotated keyring opens nothing the old root sealed.
    let KmsSealerParts { sealed, head, .. } = sealed_under_old();
    let forgot = KmsSealer::new(Kms::new(
        fips_provider(),
        Rotated {
            current: root("data-root-2"),
            retired: vec![],
        },
    ));
    assert!(forgot.unseal(b"aad", &sealed).is_err());
    assert!(head.check_tag(&forgot, DOMAIN).is_err());

    // The rotation keeps the old root as a retired root.
    let KmsSealerParts { old, sealed, head } = sealed_under_old();
    let rotated = KmsSealer::new(Kms::new(
        fips_provider(),
        Rotated {
            current: root("data-root-2"),
            retired: vec![old],
        },
    ));
    assert_eq!(
        rotated.unseal(b"aad", &sealed).unwrap(),
        b"sealed before the rotation"
    );
    head.check_tag(&rotated, DOMAIN)
        .expect("a head tagged before the rotation verifies");

    let new = rotated.seal(b"aad", b"sealed after").unwrap();
    assert_eq!(root_id_of(&sealed), "data-root-1");
    assert_eq!(
        root_id_of(&new),
        "data-root-2",
        "new data is under the new root"
    );
    assert_eq!(rotated.unseal(b"aad", &new).unwrap(), b"sealed after");
    // New heads are tagged under the new root.
    JournalHead::new(&rotated, DOMAIN, 4, [8; 32])
        .unwrap()
        .check_tag(&rotated, DOMAIN)
        .unwrap();
}

struct KmsSealerParts {
    old: SoftwareTrustRoot,
    sealed: Vec<u8>,
    head: JournalHead,
}

/// A record and a journal head made under a root that is then handed over whole
/// (its secret included) to become a retired root.
fn sealed_under_old() -> KmsSealerParts {
    struct Lend<'a>(&'a SoftwareTrustRoot);
    impl TrustRoot for Lend<'_> {
        fn key_id(&self) -> &str {
            self.0.key_id()
        }
        fn public_key(&self) -> &KemPublicKey {
            self.0.public_key()
        }
        fn unwrap(&self, kem: &dyn Kem, w: &Ciphertext) -> Result<SharedSecret, KmsError> {
            self.0.unwrap(kem, w)
        }
    }
    let old = root("data-root-1");
    let (sealed, head) = {
        let sealer = KmsSealer::new(Kms::new(fips_provider(), Lend(&old)));
        (
            sealer.seal(b"aad", b"sealed before the rotation").unwrap(),
            JournalHead::new(&sealer, DOMAIN, 3, [7; 32]).unwrap(),
        )
    };
    KmsSealerParts { old, sealed, head }
}

#[test]
fn a_record_under_a_root_the_keyring_does_not_hold_is_refused() {
    let stranger = KmsSealer::new(Kms::new(fips_provider(), root("other-root")));
    let record = stranger.seal(b"aad", b"x").unwrap();
    let rotated = KmsSealer::new(Kms::new(
        fips_provider(),
        Rotated {
            current: root("data-root-2"),
            retired: vec![root("data-root-1")],
        },
    ));
    assert!(rotated.unseal(b"aad", &record).is_err());
}
