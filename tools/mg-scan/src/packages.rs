//! Advisories for a Debian-package image (Midgard's own Linux, `deploy/host-image`).
//!
//! Ubuntu publishes one advisory per CVE and per notice, by source package; Docker's
//! packages are matched by the Go modules they were built from. Both come as OSV
//! documents, most of them long lists of other releases, so the vendored snapshot
//! (`vendor/advisory-db-host/advisories.tsv`) keeps one line per affected range:
//!
//! ```text
//! id  ecosystem  name  introduced  fixed  severity  url        (tab-separated)
//! ```
//!
//! `ecosystem` is `ubuntu` or `go`. `fixed` is the first version without the fault, `<=V`
//! where only the last affected version is known, and `-` where nothing fixes it yet.
//!
//! ## What blocks
//! A published fix the image does not have blocks, whatever the severity: the remedy is
//! only to write the lock again. With no fix published, a HIGH, CRITICAL or unscored one
//! blocks, as everywhere in this tool, and needs an exception with an owner and an
//! expiry; Ubuntu's own priority is the severity, because it judges the fault as Ubuntu
//! builds and configures the package. The rest are reported. [FR-MS-6]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

use attest::json::{self, Json};

/// The one Ubuntu release the image is built from, as OSV names it.
const UBUNTU: &str = "Ubuntu:24.04:LTS";

/// One affected range.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Range {
    pub id: String,
    pub ecosystem: String,
    pub name: String,
    pub introduced: String,
    pub fixed: String,
    pub severity: String,
    pub url: String,
}

impl Range {
    fn affects(&self, version: &str) -> bool {
        let cmp = |a: &str, b: &str| {
            if self.ecosystem == "go" {
                compare(&go_order(a), &go_order(b))
            } else {
                compare(a, b)
            }
        };
        if self.introduced != "0" && cmp(version, &self.introduced) == Ordering::Less {
            return false;
        }
        match (self.fixed.as_str(), self.fixed.strip_prefix("<=")) {
            ("-", _) => true,
            (_, Some(last)) => cmp(version, last) != Ordering::Greater,
            (fixed, None) => cmp(version, fixed) == Ordering::Less,
        }
    }

    /// Whether this range, once it affects a component, refuses a release.
    pub fn blocks(&self) -> bool {
        self.fixed != "-" || !matches!(self.severity.as_str(), "negligible" | "low" | "medium")
    }
}

/// A Go module version in a form [`compare`] orders correctly: a pre-release comes
/// before its release, as `~` does.
fn go_order(v: &str) -> String {
    v.trim_start_matches('v')
        .split('+')
        .next()
        .unwrap_or_default()
        .replacen('-', "~", 1)
}

/// Compare two Debian versions, as `dpkg --compare-versions` does.
pub fn compare(a: &str, b: &str) -> Ordering {
    fn parts(v: &str) -> (u64, &str, &str) {
        let (epoch, rest) = match v.split_once(':') {
            Some((e, r)) => (e.parse().unwrap_or(0), r),
            None => (0, v),
        };
        let (upstream, revision) = rest.rsplit_once('-').unwrap_or((rest, ""));
        (epoch, upstream, revision)
    }
    let (ea, ua, ra) = parts(a);
    let (eb, ub, rb) = parts(b);
    ea.cmp(&eb)
        .then_with(|| compare_part(ua.as_bytes(), ub.as_bytes()))
        .then_with(|| compare_part(ra.as_bytes(), rb.as_bytes()))
}

fn compare_part(mut a: &[u8], mut b: &[u8]) -> Ordering {
    // `~` sorts before the end of the string, letters before everything else.
    fn weight(c: Option<&u8>) -> i32 {
        match c {
            Some(b'~') => -1,
            Some(c) if c.is_ascii_digit() => 0,
            None => 0,
            Some(c) if c.is_ascii_alphabetic() => i32::from(*c),
            Some(c) => i32::from(*c) + 256,
        }
    }
    let digits = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
    while !a.is_empty() || !b.is_empty() {
        while a.first().is_some_and(|c| !c.is_ascii_digit())
            || b.first().is_some_and(|c| !c.is_ascii_digit())
        {
            let order = weight(a.first()).cmp(&weight(b.first()));
            if order != Ordering::Equal {
                return order;
            }
            a = a.get(1..).unwrap_or_default();
            b = b.get(1..).unwrap_or_default();
        }
        let (na, nb) = (digits(a), digits(b));
        let strip =
            |s: &[u8]| -> Vec<u8> { s.iter().copied().skip_while(|c| *c == b'0').collect() };
        let (da, db) = (strip(&a[..na]), strip(&b[..nb]));
        let order = da.len().cmp(&db.len()).then_with(|| da.cmp(&db));
        if order != Ordering::Equal {
            return order;
        }
        a = &a[na..];
        b = &b[nb..];
    }
    Ordering::Equal
}

/// The vendored snapshot, and the names it was filtered for.
#[derive(Debug, Default)]
pub struct Snapshot {
    ranges: BTreeMap<(String, String), Vec<Range>>,
    covered: BTreeSet<(String, String)>,
    /// How many ranges were read.
    pub count: usize,
}

impl Snapshot {
    pub fn load(root: &Path) -> Result<Self, String> {
        let read = |f: &str| {
            let p = root.join(f);
            std::fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))
        };
        Self::parse(&read("advisories.tsv")?, &read("packages.txt")?)
    }

    fn parse(tsv: &str, packages: &str) -> Result<Self, String> {
        let mut s = Snapshot {
            covered: names(packages)?,
            ..Snapshot::default()
        };
        for (n, line) in tsv.lines().enumerate() {
            let f: Vec<&str> = line.split('\t').collect();
            let [id, ecosystem, name, introduced, fixed, severity, url] = f.as_slice() else {
                return Err(format!("advisories.tsv line {}: not seven fields", n + 1));
            };
            if f.iter().any(|v| v.is_empty()) {
                return Err(format!("advisories.tsv line {}: an empty field", n + 1));
            }
            let r = Range {
                id: id.to_string(),
                ecosystem: ecosystem.to_string(),
                name: name.to_string(),
                introduced: introduced.to_string(),
                fixed: fixed.to_string(),
                severity: severity.to_string(),
                url: url.to_string(),
            };
            s.ranges
                .entry((r.ecosystem.clone(), r.name.clone()))
                .or_default()
                .push(r);
            s.count += 1;
        }
        Ok(s)
    }

    /// The ranges affecting `name` at `version`, one per advisory, or `None` when the
    /// snapshot was not filtered for it: absence of data is not absence of findings.
    pub fn affecting(&self, ecosystem: &str, name: &str, version: &str) -> Option<Vec<&Range>> {
        let key = (ecosystem.to_string(), name.to_string());
        if !self.covered.contains(&key) {
            return None;
        }
        let mut hit: BTreeMap<&str, &Range> = BTreeMap::new();
        for r in self.ranges.get(&key).into_iter().flatten() {
            if r.affects(version) {
                hit.entry(&r.id).or_insert(r);
            }
        }
        Some(hit.into_values().collect())
    }
}

/// `ecosystem name` per line (`mg-sbom --deb-lock … --list-packages`).
fn names(text: &str) -> Result<BTreeSet<(String, String)>, String> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| match l.split_whitespace().collect::<Vec<_>>()[..] {
            [e @ ("ubuntu" | "go"), n] => Ok((e.to_string(), n.to_string())),
            _ => Err(format!("{l:?} is not `ubuntu <source>` or `go <module>`")),
        })
        .collect()
}

/// What a `pkg:deb/…` component is matched as: (ecosystem, name, version), from its
/// package URL. An Ubuntu package is its source package; any other vendor's is the
/// modules it names. An error is a component that cannot be looked up.
pub fn lookups(purl: &str) -> Result<Vec<(&'static str, String, String)>, String> {
    let rest = purl
        .strip_prefix("pkg:deb/")
        .ok_or("not a Debian package")?;
    let (vendor, rest) = rest
        .split_once('/')
        .ok_or("its package URL names no vendor")?;
    let (_, query) = rest
        .split_once('?')
        .ok_or("its package URL has no qualifiers")?;
    let qualifier = |k: &str| {
        query
            .split('&')
            .find_map(|q| q.split_once('=').filter(|(n, _)| *n == k))
            .map(|(_, v)| v)
    };
    let pair = |v: &str| -> Result<(String, String), String> {
        let v = decode(v).ok_or("its package URL is not well encoded")?;
        match v.split_once('@') {
            Some((n, ver)) if !n.is_empty() && !ver.is_empty() => Ok((n.into(), ver.into())),
            _ => Err(format!("its package URL has {v:?}, not name@version")),
        }
    };
    if vendor == "ubuntu" {
        if qualifier("distro") != Some("ubuntu-24.04") {
            return Err("it is not from Ubuntu 24.04, the release the snapshot is for".into());
        }
        let (n, v) = pair(qualifier("upstream").ok_or("its package URL names no source package")?)?;
        return Ok(vec![("ubuntu", n, v)]);
    }
    qualifier("modules")
        .ok_or_else(|| {
            format!("no advisories are vendored for {vendor}'s packages, and it names no modules")
        })?
        .split(',')
        .map(|m| pair(m).map(|(n, v)| ("go", n, v)))
        .collect()
}

fn decode(s: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut b = s.bytes();
    while let Some(c) = b.next() {
        if c == b'%' {
            let hex = [b.next()?, b.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(c);
        }
    }
    String::from_utf8(out).ok()
}

/// One OSV document's ranges for the wanted names, and when it was last changed.
fn ranges_of(doc: &Json, wanted: &BTreeSet<(String, String)>) -> Result<Vec<Range>, String> {
    let text = |j: &Json, k: &str| j.get(k).and_then(Json::as_str).map(str::to_string);
    let list = |j: &Json, k: &str| -> Vec<Json> {
        j.get(k)
            .and_then(Json::as_array)
            .map(|a| a.to_vec())
            .unwrap_or_default()
    };
    let id = text(doc, "id").filter(|i| !i.is_empty()).ok_or("no id")?;
    if doc.get("withdrawn").is_some() {
        return Ok(Vec::new());
    }
    // Ubuntu's priority; else the word GitHub's reviewers gave it; else unscored.
    let severity = list(doc, "severity")
        .iter()
        .find(|s| text(s, "type").as_deref() == Some("Ubuntu"))
        .and_then(|s| text(s, "score"))
        .or_else(|| {
            doc.get("database_specific")
                .and_then(|d| text(d, "severity"))
        })
        .map(|s| s.to_ascii_lowercase().replace("moderate", "medium"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unscored".into());
    let url = if let Some(cve) = id.strip_prefix("UBUNTU-") {
        format!("https://ubuntu.com/security/{cve}")
    } else if id.starts_with("USN-") {
        format!("https://ubuntu.com/security/notices/{id}")
    } else {
        format!("https://osv.dev/vulnerability/{id}")
    };
    let mut out = Vec::new();
    for a in list(doc, "affected") {
        let package = a.get("package").ok_or("an affected entry has no package")?;
        let ecosystem = match text(package, "ecosystem").as_deref() {
            Some(UBUNTU) => "ubuntu",
            Some("Go") => "go",
            _ => continue,
        };
        let name = text(package, "name").ok_or("an affected package has no name")?;
        if !wanted.contains(&(ecosystem.to_string(), name.clone())) {
            continue;
        }
        let mut found = Vec::new();
        for r in list(&a, "ranges") {
            if text(&r, "type").as_deref() == Some("GIT") {
                continue;
            }
            let mut open: Option<String> = None;
            for e in list(&r, "events") {
                if let Some(v) = text(&e, "introduced") {
                    found.extend(open.replace(v).map(|i| (i, "-".to_string())));
                } else if let Some(v) = text(&e, "fixed") {
                    found.push((open.take().unwrap_or_else(|| "0".into()), v));
                } else if let Some(v) = text(&e, "last_affected") {
                    found.push((open.take().unwrap_or_else(|| "0".into()), format!("<={v}")));
                } else {
                    return Err(format!("{id}: an event that is not understood"));
                }
            }
            found.extend(open.map(|i| (i, "-".to_string())));
        }
        if found.is_empty() {
            // Listed as affected with no range to compare: every version is.
            found.push(("0".into(), "-".into()));
        }
        out.extend(found.into_iter().map(|(introduced, fixed)| Range {
            id: id.clone(),
            ecosystem: ecosystem.into(),
            name: name.clone(),
            introduced,
            fixed,
            severity: severity.clone(),
            url: url.clone(),
        }));
    }
    if out.iter().any(|r| {
        [&r.name, &r.introduced, &r.fixed, &r.severity, &r.id]
            .iter()
            .any(|v| v.is_empty() || v.contains(char::is_whitespace))
    }) {
        return Err(format!("{id}: a value with a space, or none"));
    }
    Ok(out)
}

/// A snapshot being built from OSV documents, one at a time.
#[derive(Debug, Default)]
pub struct Import {
    wanted: BTreeSet<(String, String)>,
    lines: BTreeSet<String>,
    /// How many documents were looked at.
    pub documents: usize,
    /// Each feed's newest change, `YYYY-MM-DD`.
    pub newest: BTreeMap<&'static str, String>,
}

impl Import {
    /// An import for these names (`mg-sbom --deb-lock … --list-packages`).
    pub fn new(packages: &str) -> Result<Self, String> {
        let wanted = names(packages)?;
        if wanted.is_empty() {
            return Err("no package is named".into());
        }
        Ok(Import {
            wanted,
            ..Import::default()
        })
    }

    /// Read one document. One about neither ecosystem is passed over; one that cannot
    /// be read is an error, never a silence.
    pub fn add(&mut self, text: &str) -> Result<(), String> {
        self.documents += 1;
        let feeds: Vec<&'static str> = [("ubuntu", UBUNTU), ("go", "Go")]
            .into_iter()
            .filter(|(_, e)| text.contains(&format!("\"{e}\"")))
            .map(|(k, _)| k)
            .collect();
        if feeds.is_empty() {
            return Ok(());
        }
        let doc = json::parse(text.trim())?;
        let modified = doc
            .get("modified")
            .and_then(Json::as_str)
            .and_then(|m| m.get(..10))
            .ok_or("no modified date")?;
        for f in feeds {
            let held = self.newest.entry(f).or_default();
            if modified > held.as_str() {
                *held = modified.to_string();
            }
        }
        for r in ranges_of(&doc, &self.wanted)? {
            self.lines.insert(
                [
                    &r.id,
                    &r.ecosystem,
                    &r.name,
                    &r.introduced,
                    &r.fixed,
                    &r.severity,
                    &r.url,
                ]
                .map(String::as_str)
                .join("\t"),
            );
        }
        Ok(())
    }

    /// Read every `.json` file of a tar stream. Ubuntu's export is several gigabytes
    /// unpacked, so it is never written to disk.
    pub fn add_tar(&mut self, mut tar: impl Read) -> Result<(), String> {
        let mut header = [0u8; 512];
        let mut ended = false;
        loop {
            match tar.read_exact(&mut header) {
                Ok(()) => {}
                Err(e) if ended && e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(format!("the archive is cut short: {e}")),
            }
            if header.iter().all(|b| *b == 0) {
                ended = true;
                continue;
            }
            let field = |r: std::ops::Range<usize>| {
                String::from_utf8_lossy(&header[r])
                    .trim_matches(|c: char| c == '\0' || c == ' ')
                    .to_string()
            };
            if field(257..262) != "ustar" {
                return Err("not a tar archive".into());
            }
            let size = u64::from_str_radix(&field(124..136), 8)
                .map_err(|_| "an entry's size cannot be read".to_string())?;
            let name = field(0..100);
            let mut body = Vec::new();
            let padded = size.div_ceil(512) * 512;
            let got = (&mut tar)
                .take(padded)
                .read_to_end(&mut body)
                .map_err(|e| format!("{name}: {e}"))?;
            if got as u64 != padded {
                return Err(format!("{name}: the archive is cut short"));
            }
            if matches!(header[156], b'0' | 0) && name.ends_with(".json") {
                body.truncate(size as usize);
                let text = String::from_utf8(body).map_err(|e| format!("{name}: {e}"))?;
                self.add(&text).map_err(|e| format!("{name}: {e}"))?;
            }
        }
    }

    /// How many ranges were kept.
    pub fn count(&self) -> usize {
        self.lines.len()
    }

    /// `advisories.tsv`.
    pub fn tsv(&self) -> String {
        self.lines.iter().flat_map(|l| [l.as_str(), "\n"]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_order_as_dpkg_orders_them() {
        // Each strictly before the next, and equal to itself.
        for chain in [
            &[
                "1.0~rc1",
                "1.0",
                "1.0-1",
                "1.0-1ubuntu0.1",
                "1.0-1ubuntu1",
                "1.0-2",
                "1.0.1-1",
                "1:0.1",
            ][..],
            &["8.5.0-2ubuntu10.9", "8.5.0-2ubuntu10.17"],
            &["3.12.3-1ubuntu0.9", "3.12.3-1ubuntu0.19"],
            &["2.39-0ubuntu8", "2.39-0ubuntu8.13"],
            &["1.0a", "1.0+", "1.0.0"],
            &[
                "5:29.9.3-1~ubuntu.24.04~noble",
                "5:29.10.2-1~ubuntu.24.04~noble",
            ],
        ] {
            for w in chain.windows(2) {
                assert_eq!(compare(w[0], w[1]), Ordering::Less, "{} < {}", w[0], w[1]);
                assert_eq!(compare(w[1], w[0]), Ordering::Greater);
            }
        }
        assert_eq!(compare("1.0", "1.0-0"), Ordering::Equal);
        assert_eq!(compare("0:1.01", "1.1"), Ordering::Equal);
    }

    fn range(ecosystem: &str, introduced: &str, fixed: &str, severity: &str) -> Range {
        Range {
            id: "X-1".into(),
            ecosystem: ecosystem.into(),
            name: "n".into(),
            introduced: introduced.into(),
            fixed: fixed.into(),
            severity: severity.into(),
            url: "u".into(),
        }
    }

    #[test]
    fn a_range_decides_exposure() {
        let r = range("go", "2.4.0", "2.4.2", "high");
        assert!(
            !r.affects("2.3.9") && r.affects("2.4.0") && r.affects("2.4.1") && !r.affects("2.4.2")
        );
        // A pre-release of the fixed version is still affected.
        let r = range("go", "0", "2.0.0", "high");
        assert!(r.affects("2.0.0-beta.30"));
        let r = range("go", "0", "2.0.0-beta.25", "high");
        assert!(r.affects("2.0.0-beta.9") && !r.affects("2.0.0-beta.30"));
        let r = range("go", "0", "<=28.5.2", "high");
        assert!(r.affects("28.5.2+incompatible") && !r.affects("29.0.0"));
        assert!(range("ubuntu", "0", "-", "low").affects("9"));
    }

    #[test]
    fn a_missing_fix_blocks_and_an_unfixed_fault_blocks_by_priority() {
        assert!(range("ubuntu", "0", "2", "negligible").blocks());
        for (severity, blocks) in [
            ("low", false),
            ("medium", false),
            ("high", true),
            ("critical", true),
            ("unscored", true),
        ] {
            assert_eq!(
                range("ubuntu", "0", "-", severity).blocks(),
                blocks,
                "{severity}"
            );
        }
    }

    #[test]
    fn a_component_is_looked_up_by_source_or_by_module() {
        assert_eq!(
            lookups("pkg:deb/ubuntu/libssl3t64@3.0?arch=amd64&distro=ubuntu-24.04&upstream=openssl%403.0%2B1").unwrap(),
            [("ubuntu", "openssl".to_string(), "3.0+1".to_string())]
        );
        assert_eq!(
            lookups("pkg:deb/docker/containerd.io@2?upstream=x%401&modules=a/v2%402.4.3,b%401.5.3")
                .unwrap()
                .len(),
            2
        );
        for bad in [
            "pkg:deb/ubuntu/x@1",
            "pkg:deb/ubuntu/x@1?upstream=x%401",
            "pkg:deb/ubuntu/x@1?distro=ubuntu-26.04&upstream=x%401",
            "pkg:deb/ubuntu/x@1?distro=ubuntu-24.04&upstream=x",
            "pkg:deb/docker/x@1?upstream=x%401",
            "pkg:deb/ubuntu/x@1?distro=ubuntu-24.04&upstream=x%4",
        ] {
            assert!(lookups(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_osv_document_becomes_the_ranges_of_our_packages_only() {
        let wanted = names("ubuntu openssl\ngo m/v2\n").unwrap();
        let doc = |s: &str| ranges_of(&json::parse(s).unwrap(), &wanted);
        let got = doc(
            r#"{"id":"UBUNTU-CVE-1","modified":"2026-01-01T00:00:00Z",
               "severity":[{"type":"CVSS_V3","score":"x"},{"type":"Ubuntu","score":"Medium"}],
               "affected":[
                 {"package":{"ecosystem":"Ubuntu:22.04:LTS","name":"openssl"},"ranges":[]},
                 {"package":{"ecosystem":"Ubuntu:24.04:LTS","name":"other"},"ranges":[]},
                 {"package":{"ecosystem":"Ubuntu:24.04:LTS","name":"openssl"},
                  "ranges":[{"type":"ECOSYSTEM","events":[{"introduced":"0"},{"fixed":"3.1"}]}]}]}"#,
        )
        .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].fixed.as_str(), got[0].severity.as_str()),
            ("3.1", "medium")
        );
        assert_eq!(got[0].url, "https://ubuntu.com/security/CVE-1");
        let got = doc(
            r#"{"id":"GO-1","affected":[{"package":{"ecosystem":"Go","name":"m/v2"},
               "ranges":[{"type":"SEMVER","events":[{"introduced":"0"},{"fixed":"2.1"},{"introduced":"2.3"}]}]}]}"#,
        )
        .unwrap();
        let ends: Vec<_> = got
            .iter()
            .map(|r| (r.introduced.as_str(), r.fixed.as_str()))
            .collect();
        assert_eq!(ends, [("0", "2.1"), ("2.3", "-")]);
        assert_eq!(got[0].severity, "unscored");
        assert!(doc(r#"{"id":"G","withdrawn":"2026-01-01","affected":[]}"#)
            .unwrap()
            .is_empty());
        assert!(doc(r#"{"affected":[]}"#).is_err());
    }

    #[test]
    fn a_name_outside_the_snapshot_is_not_clean() {
        let s = Snapshot::parse("A\tubuntu\tx\t0\t2\tlow\tu\n", "ubuntu x\nubuntu y\n").unwrap();
        assert_eq!(s.affecting("ubuntu", "x", "1").unwrap().len(), 1);
        assert_eq!(s.affecting("ubuntu", "x", "2").unwrap().len(), 0);
        assert_eq!(s.affecting("ubuntu", "y", "1").unwrap().len(), 0);
        assert!(s.affecting("ubuntu", "z", "1").is_none());
        assert!(s.affecting("go", "x", "1").is_none());
        assert!(Snapshot::parse("A\tubuntu\tx\n", "").is_err());
    }

    #[test]
    fn a_tar_stream_is_read_whole_or_refused() {
        let entry = |name: &str, body: &str| {
            let mut h = vec![0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            let size = format!("{:011o}", body.len());
            h[124..135].copy_from_slice(size.as_bytes());
            h[156] = b'0';
            h[257..262].copy_from_slice(b"ustar");
            h.extend_from_slice(body.as_bytes());
            h.resize(h.len().div_ceil(512) * 512, 0);
            h
        };
        let doc = r#"{"id":"USN-1","modified":"2026-12-01T00:00:00Z","affected":[{"package":
            {"ecosystem":"Ubuntu:24.04:LTS","name":"x"},"ranges":[{"events":[{"introduced":"0"},{"fixed":"2"}]}]}]}"#;
        let mut tar = entry("a/USN-1.json", doc);
        tar.extend(entry("README", "not json"));
        let cut = tar.clone();
        tar.extend([0u8; 1024]);
        let mut i = Import::new("ubuntu x\n").unwrap();
        i.add_tar(&tar[..]).unwrap();
        assert_eq!((i.count(), i.documents), (1, 1));
        assert_eq!(
            i.tsv(),
            "USN-1\tubuntu\tx\t0\t2\tunscored\thttps://ubuntu.com/security/notices/USN-1\n"
        );
        assert_eq!(i.newest["ubuntu"], "2026-12-01");
        // No end marker, half an entry, and not a tar at all.
        let read = |b: &[u8]| Import::new("ubuntu x\n").unwrap().add_tar(b);
        assert!(read(&cut).is_err());
        assert!(read(&tar[..700]).is_err());
        assert!(read(&[b'x'; 2048]).is_err());
        assert!(Import::new("").is_err());
    }
}
