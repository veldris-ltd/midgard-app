//! Bell–LaPadula dominance: a clearance dominates a marking iff it is at least
//! as high in level and holds every required compartment (no read-up + need to
//! know).

use crate::model::{Clearance, Compartment, Marking};

/// Whether `clearance` dominates `marking`.
pub fn dominates(clearance: &Clearance, marking: &Marking) -> bool {
    clearance.level >= marking.level && marking.compartments.is_subset(&clearance.compartments)
}

/// The least marking that dominates both `a` and `b`: the higher level and every
/// compartment either requires. Data fused from two sources carries this, so a
/// reader must be cleared for everything that went into it. Commutative,
/// associative and idempotent, so the order sources arrive in does not change it.
pub fn join(a: &Marking, b: &Marking) -> Marking {
    Marking {
        level: a.level.max(b.level),
        compartments: a.compartments.union(&b.compartments).cloned().collect(),
    }
}

/// The greatest clearance both `a` and `b` hold: the lower level and only the
/// compartments both hold. A service acting for someone else is cleared for no more
/// than this of its own clearance and theirs, so relaying a request never raises
/// what it may read. Commutative, associative and idempotent.
pub fn meet(a: &Clearance, b: &Clearance) -> Clearance {
    Clearance {
        level: a.level.min(b.level),
        compartments: a
            .compartments
            .intersection(&b.compartments)
            .cloned()
            .collect(),
    }
}

/// The compartments required by `marking` that `clearance` lacks.
pub fn missing_compartments(clearance: &Clearance, marking: &Marking) -> Vec<Compartment> {
    marking
        .compartments
        .difference(&clearance.compartments)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ClassificationLevel;
    use std::collections::BTreeSet;

    fn cl(level: ClassificationLevel, comps: &[&str]) -> Clearance {
        Clearance {
            level,
            compartments: comps.iter().map(|c| Compartment(c.to_string())).collect(),
        }
    }
    fn mk(level: ClassificationLevel, comps: &[&str]) -> Marking {
        Marking {
            level,
            compartments: comps.iter().map(|c| Compartment(c.to_string())).collect(),
        }
    }

    #[test]
    fn meet_is_the_greatest_lower_bound() {
        let a = cl(ClassificationLevel::TOP_SECRET, &["A", "B"]);
        let b = cl(ClassificationLevel::SECRET, &["B", "C"]);
        let m = meet(&a, &b);
        assert_eq!(m, cl(ClassificationLevel::SECRET, &["B"]));
        assert_eq!(meet(&b, &a), m);
        assert_eq!(meet(&a, &a), a);
        // Whatever the meet dominates, both dominate.
        let marking = mk(ClassificationLevel::SECRET, &["B"]);
        assert!(dominates(&m, &marking) && dominates(&a, &marking) && dominates(&b, &marking));
        assert!(!dominates(&m, &mk(ClassificationLevel::SECRET, &["A"])));
    }

    #[test]
    fn reflexive() {
        let c = cl(ClassificationLevel::SECRET, &["A"]);
        let m = mk(ClassificationLevel::SECRET, &["A"]);
        assert!(dominates(&c, &m));
    }

    #[test]
    fn no_read_up() {
        let c = cl(ClassificationLevel::CONFIDENTIAL, &[]);
        let m = mk(ClassificationLevel::SECRET, &[]);
        assert!(!dominates(&c, &m));
    }

    #[test]
    fn missing_compartment_denies() {
        let c = cl(ClassificationLevel::TOP_SECRET, &["A"]);
        let m = mk(ClassificationLevel::SECRET, &["A", "B"]);
        assert!(!dominates(&c, &m));
        assert_eq!(
            missing_compartments(&c, &m),
            vec![Compartment("B".to_string())]
        );
    }

    #[test]
    fn join_is_the_least_upper_bound() {
        let a = mk(ClassificationLevel::SECRET, &["A"]);
        let b = mk(ClassificationLevel::CONFIDENTIAL, &["B"]);
        let j = join(&a, &b);
        assert_eq!(j, mk(ClassificationLevel::SECRET, &["A", "B"]));
        assert_eq!(join(&b, &a), j);
        assert_eq!(join(&j, &a), j);
        // A clearance for the join reads both; one for either alone does not read the join.
        let both = cl(ClassificationLevel::SECRET, &["A", "B"]);
        assert!(dominates(&both, &j));
        assert!(!dominates(&cl(ClassificationLevel::SECRET, &["A"]), &j));
        assert!(!dominates(&cl(ClassificationLevel::TOP_SECRET, &["B"]), &j));
    }

    #[test]
    fn empty_marking_dominated_by_any_level() {
        let c = cl(ClassificationLevel::UNCLASSIFIED, &[]);
        let m = mk(ClassificationLevel::UNCLASSIFIED, &[]);
        assert!(dominates(&c, &m));
        let _ = BTreeSet::<Compartment>::new();
    }
}
