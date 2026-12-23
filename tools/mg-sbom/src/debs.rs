//! The bill of materials of a Debian-package image, from its lock file.
//!
//! `deploy/host-image/host-image.lock` pins every package in Midgard's own Linux, the
//! ones the base file system already holds included. Each becomes a `pkg:deb/…`
//! component. Two things `mg-scan` needs travel in the package URL's qualifiers:
//!
//!   * `upstream=<source>@<version>`: Ubuntu publishes its advisories by source package;
//!   * `modules=<module>@<version>,…`: a package from another vendor is not in Ubuntu's
//!     advisories, so it names the Go modules it was built from instead.
//!
//! Licences come from a reviewed table, one line per source package. A package missing
//! from it gets none, which `mg-scan` refuses; it is never guessed. [AC-RF-SC-4c]

use std::collections::{BTreeMap, BTreeSet};

use crate::{Component, Ecosystem, Source};

/// Percent-encode a package URL's version or qualifier value.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `source  SPDX expression` per line; `#` starts a comment line.
fn licences(text: &str) -> Result<BTreeMap<&str, &str>, String> {
    let mut out = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (source, expression) = line
            .split_once(char::is_whitespace)
            .ok_or_else(|| format!("licences line {}: no licence", n + 1))?;
        if out.insert(source, expression.trim()).is_some() {
            return Err(format!("licences line {}: {source} is listed twice", n + 1));
        }
    }
    Ok(out)
}

/// The lock's rows for `arch` (`amd64` or `arm64`), as components sorted by name.
pub fn components(lock: &str, licence_table: &str, arch: &str) -> Result<Vec<Component>, String> {
    let licences = licences(licence_table)?;
    let mut modules: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut rows = Vec::new();
    for (n, line) in lock.lines().enumerate() {
        let f: Vec<&str> = line.split_whitespace().collect();
        match f.as_slice() {
            [] => {}
            [first, ..] if first.starts_with('#') => {}
            ["base", _, _, _] | ["key", _, _, _] => {}
            ["module", package, module, version] => modules
                .entry(package)
                .or_default()
                .push(format!("{}%40{}", encode(module), encode(version))),
            ["deb", a, name, version, source, source_version, sha256, url] => {
                if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(format!("lock line {}: {sha256:?} is not a SHA-256", n + 1));
                }
                // Whose advisories speak for it is decided by where it is fetched from.
                let vendor = if url.starts_with("https://snapshot.ubuntu.com/ubuntu/") {
                    "ubuntu"
                } else if url.starts_with("https://download.docker.com/linux/ubuntu/") {
                    "docker"
                } else {
                    return Err(format!("lock line {}: unknown archive {url}", n + 1));
                };
                if *a == arch {
                    rows.push((
                        *name,
                        *version,
                        *source,
                        *source_version,
                        Some(*sha256),
                        vendor,
                    ));
                }
            }
            ["in-base", a, name, version, source, source_version] => {
                if *a == arch {
                    rows.push((*name, *version, *source, *source_version, None, "ubuntu"));
                }
            }
            _ => return Err(format!("lock line {}: not understood: {line}", n + 1)),
        }
    }
    if rows.is_empty() {
        return Err(format!("the lock lists no package for {arch}"));
    }
    rows.sort_unstable();
    let mut seen = BTreeSet::new();
    rows.into_iter()
        .map(|(name, version, source, source_version, sha256, vendor)| {
            if !seen.insert(name) {
                return Err(format!("the lock lists {name} twice for {arch}"));
            }
            let mut purl = format!(
                "pkg:deb/{vendor}/{name}@{}?arch={arch}&distro=ubuntu-24.04&upstream={source}%40{}",
                encode(version),
                encode(source_version)
            );
            if vendor != "ubuntu" {
                let built_from = modules.get(name).ok_or_else(|| {
                    format!("{name} is not Ubuntu's, and the lock has no module line for it: its advisories could not be looked up")
                })?;
                purl.push_str("&modules=");
                purl.push_str(&built_from.join(","));
            }
            Ok(Component {
                name: name.into(),
                version: version.into(),
                licence: licences.get(source).map(|l| l.to_string()),
                checksum: sha256.map(str::to_string),
                sha512: None,
                source: Source::Registry,
                ecosystem: Ecosystem::Deb,
                purl: Some(purl),
            })
        })
        .collect()
}

/// What an advisory snapshot for this lock has to cover: `ubuntu <source>` and
/// `go <module>` lines, sorted, for both architectures.
pub fn advisory_names(lock: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    for line in lock.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        match f.as_slice() {
            ["module", _, module, _] => out.insert(format!("go {module}")),
            ["deb", _, _, _, source, _, _, url] if url.contains("//snapshot.ubuntu.com/") => {
                out.insert(format!("ubuntu {source}"))
            }
            ["in-base", _, _, _, source, _] => out.insert(format!("ubuntu {source}")),
            _ => false,
        };
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUM: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn lock() -> String {
        format!(
            "# a comment\n\
             key all {SUM} https://download.docker.com/linux/ubuntu/gpg\n\
             module docker-ce github.com/moby/moby/v2 2.0.0-beta.30\n\
             base amd64 {SUM} https://cdimage.ubuntu.com/base.tar.gz\n\
             deb amd64 libssl3t64 3.0.13-0ubuntu3.9 openssl 3.0.13-0ubuntu3.9 {SUM} https://snapshot.ubuntu.com/ubuntu/S/pool/libssl.deb\n\
             deb amd64 docker-ce 5:29.10.2-1~u docker-ce 5:29.10.2-1~u {SUM} https://download.docker.com/linux/ubuntu/dists/d.deb\n\
             in-base amd64 bash 5.2.21-2ubuntu4 bash 5.2.21-2ubuntu4\n\
             in-base arm64 dash 0.5.12 dash 0.5.12\n"
        )
    }

    #[test]
    fn every_package_of_the_architecture_is_a_component() {
        let c = components(
            &lock(),
            "openssl Apache-2.0\n# note\nbash  GPL-3.0-or-later\n",
            "amd64",
        )
        .unwrap();
        let names: Vec<_> = c.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["bash", "docker-ce", "libssl3t64"]);
        assert_eq!(c[0].checksum, None);
        assert_eq!(c[0].licence.as_deref(), Some("GPL-3.0-or-later"));
        // Not in the table: no licence, which mg-scan refuses.
        assert_eq!(c[1].licence, None);
        assert_eq!(
            c[1].purl.as_deref(),
            Some("pkg:deb/docker/docker-ce@5%3A29.10.2-1~u?arch=amd64&distro=ubuntu-24.04&upstream=docker-ce%405%3A29.10.2-1~u&modules=github.com/moby/moby/v2%402.0.0-beta.30")
        );
        // The licence is looked up by source package.
        assert_eq!(c[2].licence.as_deref(), Some("Apache-2.0"));
        assert_eq!(c[2].checksum.as_deref(), Some(SUM));
    }

    #[test]
    fn a_package_nobody_could_scan_or_a_line_nobody_can_read_is_refused() {
        let no_module = lock().replace("module docker-ce", "# docker-ce");
        assert!(components(&no_module, "", "amd64")
            .unwrap_err()
            .contains("module line"));
        let elsewhere = lock().replace("https://snapshot.ubuntu.com", "https://example.invalid");
        assert!(components(&elsewhere, "", "amd64")
            .unwrap_err()
            .contains("unknown archive"));
        let extra = format!("{}deb amd64 half\n", lock());
        assert!(components(&extra, "", "amd64")
            .unwrap_err()
            .contains("not understood"));
        let twice = format!("{}in-base amd64 bash 1 bash 1\n", lock());
        assert!(components(&twice, "", "amd64")
            .unwrap_err()
            .contains("twice"));
        assert!(components(&lock(), "", "riscv64").is_err());
        assert!(components(&lock(), "bash MIT\nbash MIT\n", "amd64").is_err());
    }

    #[test]
    fn the_snapshot_covers_sources_and_modules_of_both_architectures() {
        assert_eq!(
            advisory_names(&lock()),
            [
                "go github.com/moby/moby/v2",
                "ubuntu bash",
                "ubuntu dash",
                "ubuntu openssl"
            ]
        );
    }
}
