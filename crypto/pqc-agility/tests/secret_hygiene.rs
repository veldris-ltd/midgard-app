//! Source-text guard over secret hygiene outside `SecretBytes`: the functions that
//! derive or return session keys, resumption secrets, data-encryption keys and ML-KEM
//! shared secrets must hand them back in a wiping type (`Zeroizing` or `SecretArray`),
//! never as a plain `[u8; 32]` that outlives its use on the stack, and the FIPS backend
//! must never grow a secret key `Vec` after writing key bytes into it (a realloc leaves
//! the old buffer in freed memory). [AC-51.2] [NFR-PQ-2] [VLD-ANB-MIDGARD-0036]

use std::path::{Path, PathBuf};

fn source(rel: &str) -> (PathBuf, String) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    (path, text)
}

/// Every signature of `fn <name>` in `src`, from the name to the opening brace, so a
/// return type on a later line of a wrapped signature is still seen.
fn signatures<'a>(src: &'a str, name: &str) -> Vec<&'a str> {
    let needle = format!("fn {name}");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = src[from..].find(&needle) {
        let start = from + i;
        let after = start + needle.len();
        // `fn binder_key` must not match `fn binder_key_v2`.
        let next = src[after..].chars().next();
        if matches!(next, Some('(') | Some('<')) {
            let end = src[after..].find('{').map_or(src.len(), |j| after + j);
            out.push(&src[start..end]);
        }
        from = after;
    }
    out
}

/// `(file, functions)` pairs: each function must exist in its file and none may return
/// a bare `[u8; 32]`.
const GUARDED: &[(&str, &[&str])] = &[
    ("src/backend/fips.rs", &["mlkem_encaps", "mlkem_decaps"]),
    ("../pq-mtls/src/handshake.rs", &["derive_traffic"]),
    ("../pq-mtls/src/session.rs", &["resumption_secret"]),
    (
        "../pq-mtls/src/resumption.rs",
        &["binder_key", "resume_traffic"],
    ),
    ("../../services/kms/src/lib.rs", &["derive_dek"]),
];

#[test]
fn derived_secrets_are_never_returned_as_plain_arrays() {
    for (file, names) in GUARDED {
        let (path, src) = source(file);
        for name in *names {
            let sigs = signatures(&src, name);
            assert!(
                !sigs.is_empty(),
                "{}: fn {name} not found; update this guard if it moved",
                path.display()
            );
            for sig in sigs {
                let compact: String = sig.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(
                    !compact.contains("-> [u8; 32]"),
                    "{}: fn {name} returns a plain [u8; 32]; wrap it in Zeroizing or \
                     SecretArray: {compact}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn fips_backend_never_grows_a_secret_key() {
    let (path, src) = source("src/backend/fips.rs");
    assert!(
        !src.contains("sk.extend_from_slice"),
        "{}: a secret key Vec is grown after holding key bytes; allocate it at its final \
         size and copy into it",
        path.display()
    );
}

/// AMN-FMV-010: the decapsulation and signing paths hand the vendored FIPS crates
/// their secret arrays by value (their API takes nothing else). Each array handed over
/// must be a `Zeroizing` wrapper's contents (`*name` where `name` is bound to a
/// `Zeroizing::new(..)`), the frames the copy went through must be scrubbed after
/// the call, and no shared secret may be built from a bare by-value array.
/// [AC-51.2] [NFR-PQ-2]
#[test]
fn fips_backend_hands_over_secret_arrays_only_from_wiping_wrappers() {
    let (path, src) = source("src/backend/fips.rs");
    let lines: Vec<&str> = src.lines().collect();
    let mut handoffs = 0;
    for (i, line) in lines.iter().enumerate() {
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
        for pat in ["try_from_bytes(*", "::from(*"] {
            let Some(at) = code.find(pat) else { continue };
            handoffs += 1;
            let rest = &code[at + pat.len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            // The binding, searched backwards from the hand-off.
            let bound = lines[..i].iter().rev().take(12).any(|l| {
                (l.contains(&format!("let {name}:")) || l.contains(&format!("let {name} =")))
                    && l.contains("Zeroizing")
            });
            assert!(
                bound,
                "{}:{}: `{pat}{name}` hands over an array that is not a Zeroizing \
                 wrapper's contents",
                path.display(),
                i + 1
            );
            let scrubbed = lines[i..]
                .iter()
                .take(12)
                .any(|l| l.contains("scrub_stack()"));
            assert!(
                scrubbed,
                "{}:{}: a by-value secret hand-off is not followed by scrub_stack()",
                path.display(),
                i + 1
            );
        }
        assert!(
            !code.contains("SharedSecret::from_bytes(*"),
            "{}:{}: a shared secret built from a by-value array; use from_zeroizing",
            path.display(),
            i + 1
        );
    }
    // ML-KEM-768/1024 decapsulation, ML-DSA-44/65/87 signing, and the X25519 static
    // scalar: if this drops, the guard above is no longer looking at those paths.
    assert!(
        handoffs >= 3,
        "{}: expected the decapsulation, signing and X25519 hand-offs; found {handoffs}",
        path.display()
    );
}

/// AMN-FMV-010: the decapsulation and signing paths still work end to end with every
/// hand-off wrapped and scrubbed. [AC-51.2]
#[cfg(feature = "backend-fips")]
#[test]
fn wrapped_decapsulation_and_signing_round_trip() {
    use pqc_agility::backend::fips::provider;
    use pqc_agility::{KemSuiteId, OsRng, SigId};
    let p = provider();
    for suite in [KemSuiteId::MlKem768, KemSuiteId::HybridX25519MlKem1024] {
        let kem = p.kem_for(suite).unwrap();
        let (pk, sk) = kem.keypair(&mut OsRng).unwrap();
        let (ct, sent) = kem.encapsulate(&pk, &mut OsRng).unwrap();
        assert_eq!(sent.expose(), kem.decapsulate(&sk, &ct).unwrap().expose());
    }
    for alg in [SigId::MlDsa65, SigId::SlhDsaSha2_128s] {
        let s = p.sig_for(alg).unwrap();
        let (vk, sk) = s.keypair(&mut OsRng).unwrap();
        let sig = s.sign(&sk, b"hygiene").unwrap();
        s.verify(&vk, b"hygiene", &sig).unwrap();
    }
}
