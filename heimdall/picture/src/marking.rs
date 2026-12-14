//! Feed markings: what each feed's observations are marked at, declared by whoever
//! runs the service, never by the feed. An entity carries the join of the markings of
//! every feed that has contributed to it, so a reader sees it only when cleared for
//! everything that went into it. Markings only rise: a later, lower declaration does
//! not lower an entity already fused. [NFR-SEC-2]

use std::collections::BTreeMap;

use policy::{join, ClassificationLevel, Marking};

/// The open marking: unclassified, no compartments. What an entity read from a
/// picture written before markings were carried starts at, until the service that
/// holds it raises it to its feeds' declared markings.
pub fn open_marking() -> Marking {
    Marking {
        level: ClassificationLevel::UNCLASSIFIED,
        compartments: Default::default(),
    }
}

/// The marking each feed's observations carry: a floor every feed is marked at least
/// at, and the markings declared for particular feeds above it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedMarkings {
    floor: Marking,
    declared: BTreeMap<String, Marking>,
}

impl Default for FeedMarkings {
    /// Every feed open.
    fn default() -> Self {
        Self::with_floor(open_marking())
    }
}

impl FeedMarkings {
    /// Every feed marked `floor`, until a feed is declared higher.
    pub fn with_floor(floor: Marking) -> Self {
        Self {
            floor,
            declared: BTreeMap::new(),
        }
    }

    /// Mark `feed`'s observations `marking`, joined with the floor: a declaration
    /// never takes a feed below it.
    pub fn declare(mut self, feed: impl Into<String>, marking: Marking) -> Self {
        let marking = join(&self.floor, &marking);
        self.declared.insert(feed.into(), marking);
        self
    }

    /// The marking `feed`'s observations carry.
    pub fn for_feed(&self, feed: &str) -> Marking {
        self.declared
            .get(feed)
            .cloned()
            .unwrap_or_else(|| self.floor.clone())
    }

    /// The marking an entity contributed to by `sources` carries at least: the join of
    /// every source's marking, and the floor.
    pub fn for_sources<'a>(&self, sources: impl IntoIterator<Item = &'a String>) -> Marking {
        sources
            .into_iter()
            .fold(self.floor.clone(), |m, feed| join(&m, &self.for_feed(feed)))
    }

    /// The floor every feed is marked at least at.
    pub fn floor(&self) -> &Marking {
        &self.floor
    }

    /// The feeds declared, with their markings (each already joined with the floor).
    pub fn declared(&self) -> impl Iterator<Item = (&String, &Marking)> {
        self.declared.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use policy::Compartment;

    fn mk(level: ClassificationLevel, comps: &[&str]) -> Marking {
        Marking {
            level,
            compartments: comps.iter().map(|c| Compartment(c.to_string())).collect(),
        }
    }

    #[test]
    fn an_undeclared_feed_is_at_the_floor_and_a_declared_one_never_below_it() {
        let floor = mk(ClassificationLevel::CONFIDENTIAL, &["OPS"]);
        let markings = FeedMarkings::with_floor(floor.clone())
            .declare("radar-1", mk(ClassificationLevel::SECRET, &[]))
            .declare("ais", mk(ClassificationLevel::UNCLASSIFIED, &[]));
        assert_eq!(markings.for_feed("unknown"), floor);
        assert_eq!(
            markings.for_feed("radar-1"),
            mk(ClassificationLevel::SECRET, &["OPS"])
        );
        assert_eq!(markings.for_feed("ais"), floor);
    }

    #[test]
    fn an_entity_is_marked_for_every_feed_behind_it() {
        let markings = FeedMarkings::default()
            .declare("radar-1", mk(ClassificationLevel::SECRET, &["A"]))
            .declare("sigint", mk(ClassificationLevel::CONFIDENTIAL, &["B"]));
        let sources: Vec<String> = vec!["radar-1".into(), "sigint".into(), "ais".into()];
        assert_eq!(
            markings.for_sources(&sources),
            mk(ClassificationLevel::SECRET, &["A", "B"])
        );
        assert_eq!(markings.for_sources(&Vec::<String>::new()), open_marking());
    }
}
