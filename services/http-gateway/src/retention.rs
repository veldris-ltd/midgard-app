//! Retention enforcement: the sweep that disposes of what the operator's retention
//! periods have run out for, and compacts what erasure left behind. (AMN-SOC-009)
//! [VLD-ANB-MIDGARD-0070] [NFR-PRV-1]
//!
//! The operator sets the periods in `retention.json` in the state directory, approved
//! with `mg-admin policy approve` exactly like `policy.json` (an edited file refuses to
//! boot, so no one who can write the state directory can shorten a period unnoticed):
//!
//! ```json
//! {"objectTypes": {"person": 365, "contact": 30}}
//! ```
//!
//! Each entry is an object type and a whole number of days. An object of that type is
//! disposed of once that many days have passed since it was last written; types not
//! named are kept. The sweep runs at every boot of the gateway and whenever the
//! operator runs `mg-admin retention sweep` (from cron, say, for a gateway that seldom
//! restarts). It records each disposal in the governance ledger **before** it happens,
//! naming the type, the count and the period, never an object id; disposal is
//! [`DurableObjectStore::erase_objects`], so the objects' data keys are shredded and
//! the store compacted. It then compacts the object store and the identity directory
//! of records that erasure, key rotation or superseded writes left. Compaction is not
//! recorded: it drops only records whose keys are already destroyed (each destruction
//! was recorded when it happened) or that a later write superseded, and a boot that
//! wrote a ledger entry for it would differ from the next boot for no event.

use std::collections::BTreeMap;

use fabric::{Disposal, DurableObjectStore, DAY_SECS};
use iam::DurableDirectory;

use crate::json::{parse, Json};

/// The audit action a retention disposal is recorded under.
pub const OBJECTS_DISPOSED: &str = "RETENTION objects disposed";

/// The operator's retention periods: days per object type. (AMN-SOC-009)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Object type → days after its last write that an object is kept.
    pub object_types: BTreeMap<String, u64>,
}

impl RetentionPolicy {
    /// The periods in seconds, as the store takes them.
    fn object_type_secs(&self) -> BTreeMap<String, u64> {
        self.object_types
            .iter()
            .map(|(t, days)| (t.clone(), days.saturating_mul(DAY_SECS)))
            .collect()
    }
}

/// Parse `retention.json`. Unknown keys, and a period that is not a whole number of
/// days of at least one, are refused rather than read as "keep for ever" or "dispose
/// of at once". (AMN-SOC-009)
pub fn parse_retention(text: &str) -> Result<RetentionPolicy, String> {
    let json = parse(text).map_err(|e| format!("retention.json: {e}"))?;
    let Json::Obj(fields) = &json else {
        return Err("retention.json must be a JSON object".into());
    };
    let mut policy = RetentionPolicy::default();
    for (key, value) in fields {
        if key != "objectTypes" {
            return Err(format!("retention.json: unknown key {key:?}"));
        }
        let Json::Obj(types) = value else {
            return Err("retention.json: \"objectTypes\" must be an object".into());
        };
        for (object_type, days) in types {
            let days = match days {
                Json::Int(d) if *d >= 1 => *d as u64,
                _ => {
                    return Err(format!(
                        "retention.json: the period for {object_type:?} must be a whole \
                         number of days, at least 1"
                    ))
                }
            };
            if policy
                .object_types
                .insert(object_type.clone(), days)
                .is_some()
            {
                return Err(format!("retention.json: {object_type:?} is given twice"));
            }
        }
    }
    Ok(policy)
}

/// What one sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sweep {
    /// Objects disposed of, by type.
    pub disposed: BTreeMap<String, usize>,
    /// Records compaction dropped from the object store.
    pub store_dropped: u64,
    /// Records compaction dropped from the identity directory.
    pub directory_dropped: u64,
}

/// Sweep `store` (and `directory`, if given) at `now`: dispose of the objects
/// `policy`'s periods have run out for, then compact both. `record(action, resource)`
/// writes each disposal to the audit ledger before it is taken; if it fails, nothing
/// more is disposed of. (AMN-SOC-009) [VLD-ANB-MIDGARD-0070]
pub fn sweep(
    policy: &RetentionPolicy,
    store: &mut DurableObjectStore,
    directory: Option<&mut DurableDirectory>,
    now: u64,
    record: &mut dyn FnMut(&str, &str) -> Result<(), String>,
) -> Result<Sweep, String> {
    let mut done = Sweep::default();
    let due = store.due_for_disposal(&policy.object_type_secs(), now);
    let mut by_type: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in due {
        if let Some(object) = fabric::ObjectStore::get_object(store, &id) {
            by_type.entry(object.type_id.clone()).or_default().push(id);
        }
    }
    for (object_type, ids) in by_type {
        let days = policy.object_types.get(&object_type).copied().unwrap_or(0);
        record(
            OBJECTS_DISPOSED,
            &format!("type:{object_type} count:{} period:{days}d", ids.len()),
        )?;
        let n = store
            .erase_objects(&ids, Disposal::Retention)
            .map_err(|e| format!("the retention disposal of {object_type} failed: {e}"))?;
        done.disposed.insert(object_type, n);
    }
    if store.compactable() > 0 {
        done.store_dropped = store
            .compact(now)
            .map_err(|e| format!("the object store did not compact: {e}"))?;
    }
    if let Some(directory) = directory {
        if directory.compactable() > 0 {
            done.directory_dropped = directory
                .compact()
                .map_err(|e| format!("the identity directory did not compact: {e}"))?;
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [VLD-ANB-MIDGARD-0070] A period is a whole number of days of at least one;
    /// anything else, and any other key, is refused. (AMN-SOC-009)
    #[test]
    fn retention_files_are_parsed_strictly() {
        let policy =
            parse_retention(r#"{"objectTypes": {"person": 365, "contact": 30}}"#).expect("parses");
        assert_eq!(policy.object_types.get("person"), Some(&365));
        assert_eq!(policy.object_types.get("contact"), Some(&30));
        assert_eq!(parse_retention("{}").unwrap(), RetentionPolicy::default());
        for bad in [
            r#"{"objectTypes": {"person": 0}}"#,
            r#"{"objectTypes": {"person": -3}}"#,
            r#"{"objectTypes": {"person": 1.5}}"#,
            r#"{"objectTypes": {"person": "365"}}"#,
            r#"{"objectTypes": {"person": 3, "person": 4}}"#,
            r#"{"objectTypes": []}"#,
            r#"{"objects": {"person": 3}}"#,
            r#"[]"#,
        ] {
            assert!(parse_retention(bad).is_err(), "{bad} is refused");
        }
    }

    #[cfg(feature = "backend-fips")]
    mod sweeping {
        use super::*;
        use fabric::{ObjectInstance, ObjectStore};
        use kms::{Kms, KmsSealer, SoftwareTrustRoot};
        use policy::{ClassificationLevel, Marking};
        use pqc_agility::backend::fips::provider as fips_provider;
        use pqc_agility::Rng;

        const T0: u64 = 1_700_000_000;

        struct SeedRng(u64);
        impl Rng for SeedRng {
            fn fill(&mut self, buf: &mut [u8]) {
                for b in buf {
                    self.0 = self
                        .0
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1);
                    *b = (self.0 >> 33) as u8;
                }
            }
        }

        fn store(tag: &str) -> (std::path::PathBuf, DurableObjectStore) {
            let uniq = Box::into_raw(Box::new(0u8)) as usize;
            let dir = std::env::temp_dir().join(format!(
                "retention-sweep-{tag}-{}-{uniq}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let root = SoftwareTrustRoot::generate(&fips_provider(), "sweep-root", &mut SeedRng(3))
                .unwrap();
            let sealer = Box::new(KmsSealer::new(Kms::new(fips_provider(), root)));
            let store =
                DurableObjectStore::open(dir.join("objects.store"), sealer, "sweep").unwrap();
            (dir, store)
        }

        fn object(id: &str, type_id: &str) -> ObjectInstance {
            ObjectInstance {
                id: id.into(),
                type_id: type_id.into(),
                properties: Default::default(),
                marking: Marking {
                    level: ClassificationLevel::UNCLASSIFIED,
                    compartments: Default::default(),
                },
                allowed_purposes: Default::default(),
            }
        }

        /// [VLD-ANB-MIDGARD-0070] [AC-M-4] The sweep disposes of the objects past their
        /// type's period, records each disposal (type, count, period, never an id)
        /// before it happens, and compacts; a disposal the ledger cannot record does
        /// not happen. (AMN-SOC-009)
        #[test]
        fn the_sweep_disposes_and_records() {
            let (dir, mut s) = store("records");
            s.put_object_at(object("p-old", "person"), T0).unwrap();
            s.put_object_at(object("p-older", "person"), T0 - DAY_SECS)
                .unwrap();
            s.put_object_at(object("p-new", "person"), T0 + 20 * DAY_SECS)
                .unwrap();
            s.put_object_at(object("c-old", "case"), T0).unwrap();
            let policy = parse_retention(r#"{"objectTypes": {"person": 30}}"#).unwrap();
            let now = T0 + 31 * DAY_SECS;

            // The ledger refuses: nothing is disposed of.
            let refused = sweep(&policy, &mut s, None, now, &mut |_, _| {
                Err("the ledger is full".into())
            });
            assert!(refused.is_err());
            assert!(s.get_object("p-old").is_some() && s.get_object("p-older").is_some());

            let mut recorded = Vec::new();
            let done = sweep(&policy, &mut s, None, now, &mut |action, resource| {
                recorded.push((action.to_string(), resource.to_string()));
                Ok(())
            })
            .unwrap();
            assert_eq!(done.disposed.get("person"), Some(&2));
            assert_eq!(
                recorded.first(),
                Some(&(
                    OBJECTS_DISPOSED.to_string(),
                    "type:person count:2 period:30d".to_string()
                ))
            );
            assert!(
                recorded.iter().all(|(_, r)| !r.contains("p-old")),
                "no object id is recorded: {recorded:?}"
            );
            assert!(s.get_object("p-old").is_none() && s.get_object("p-older").is_none());
            assert!(s.get_object("p-new").is_some() && s.get_object("c-old").is_some());
            assert_eq!(s.compactable(), 0);

            // Nothing more is due: a second sweep records nothing.
            let mut again = Vec::new();
            sweep(&policy, &mut s, None, now, &mut |a, r| {
                again.push((a.to_string(), r.to_string()));
                Ok(())
            })
            .unwrap();
            assert!(again.is_empty(), "{again:?}");
            drop(s);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
