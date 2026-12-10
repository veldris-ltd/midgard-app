//! `mg-model` — sign a model's weights into the manifest the Mimir plane loads, and check
//! a model directory the way the plane does. Offline. [AC-MI-7] [FR-MS-4] [NFR-PQ-3]
//!
//! ```text
//! mg-model keygen --out DIR [--key-id ID]
//! mg-model sign   --weights FILE --id ID --family FAMILY --version V --quantisation Q
//!                 --licence SPDX --keystore FILE [--osi-approved] [--redistributable]
//!                 --sha256 HEX [--min-gpus N] [--min-vram-gb N] [--multinode] [--out FILE]
//! mg-model verify --dir DIR --trust FILE
//! mg-model pack   --dir DIR --model-trust FILE --keystore FILE --out FILE
//! mg-model unpack --bundle FILE --bundle-trust FILE --model-trust FILE --out DIR
//! mg-model rewrap --keystore FILE --keystore-passphrase-file OLD
//!                 --new-passphrase-file NEW
//! mg-model revoke --keystore FILE --list FILE (--add ID,.. | --remove ID,..)
//! ```
//!
//! `revoke` keeps a model revocation list (`mimir-server`'s `revoked.list`): it reads
//! the list at `--list` if there is one, checks it is signed by the keystore's key, adds
//! or removes ids, and writes it back as the next issue, signed by the model-signing key
//! inside its custodian. A running service refuses an unsigned list, one signed by
//! another key, and one older than a list it has accepted, and remembers across restarts
//! that it accepted one, so neither deleting nor replacing the list undoes a
//! revocation. (AMN-CRY-030) [VLD-ANB-MIDGARD-0057]
//!
//! `keygen` writes `DIR/model-signing.keystore`, the ML-DSA-65 signing key sealed at
//! rest, and `DIR/model-signing.pub`, the trust key `mimir-server --model-trust` reads.
//! It never overwrites either. The keystore is format version 3: its custody root is
//! wrapped under the keystore passphrase, and keygen refuses to run without one. Keep the
//! keystore in staging; only the public key goes into the enclosure, through the pinned
//! trust set (`deploy/trust/model-signing.pub`, published by the key ceremony), never
//! through the volume that holds the weights. [VLD-ANB-MIDGARD-0028]
//! The directory is created owner-only (0700), the keystore 0600, the passphrase must be
//! a strong one (`attest::rewrap::check_new_passphrase`), and before keygen reports
//! success it reads the keystore back from disk, signs a test message through the
//! custodian and verifies it under the exported trust key; if that pairwise check
//! fails, both files are removed. (AMN-CRY-038) (AMN-CRY-036)
//!
//! `rewrap` changes the keystore's passphrase (or re-wraps it at the current PBKDF2
//! cost): the same keys, the same trust key, under the passphrase in
//! `--new-passphrase-file`. The keystore is never overwritten in place: the new file is
//! staged, read back and checked, then renamed over the old one, and the original is kept
//! as `FILE.pre-rewrap` for the operator to destroy, with the old passphrase, once the
//! new one is in its place. (AMN-CRY-013) (AMN-CRY-016)
//!
//! `sign` and `pack` sign inside the keystore's custodian (`kms::SigningRoot`); the
//! signing key is never copied out of it (AMN-CRY-011). `pack` signs a sequence, the
//! time of packing, into the bundle so an importer keeping a floor refuses an older one
//! (AMN-CRY-007).
//!
//! `sign` streams the weights through SHA-256 and recognises their format from their
//! first bytes: GGUF or safetensors, and nothing else. It signs the digest, the file's
//! name, format, quantisation and size, the family, the licence and the hardware the
//! model needs, and writes `model.manifest` beside the weights (or `--out`), never over
//! an existing file. The manifest is format 2: signed over its own bytes, so the plane
//! checks the signature before it parses the file. `--sha256` is required: the digest
//! the upstream published must match what was read, or nothing is signed, so a download
//! whose digest was never checked is never signed. [MG-SEC-14] [VLD-ANB-MIDGARD-0028]
//!
//! `verify` runs the plane's load gate on a model directory: the signature against the
//! trust key, the family, the hardware against this node, and the weights' size, format
//! and digest. Exit 1 on any refusal, 2 on bad usage. It keeps no release floor: the
//! anti-rollback check is `mimir-server`'s, against the releases it has served. Like
//! `mimir-server`, it refuses a trust file inside the model directory, and so do `pack`
//! and `unpack`. [VLD-ANB-MIDGARD-0028]
//!
//! `pack` carries a model across the air gap as one signed bundle. [AC-MS-3] [FR-B-5]
//! It runs the load gate on `--dir` first, so only a model that verifies is packed, and
//! packs the very bytes that were verified: the manifest as it was read, and the weights
//! through the handle they were hashed through, each refused unless it still has the
//! verified digest — never the files re-opened by name. [MG-SEC-14]
//! It writes `model.manifest` and the weights as `model-bundle` artefacts, a chunk at a
//! time (bundle format version 2), so the weights are never held in memory. The bundle is
//! signed with the Bifrost admission keystore (`--keystore`, ML-DSA-65), not the model
//! key: a bundle proves how the files travelled, and the model manifest proves what they
//! are.
//!
//! `unpack` imports that bundle offline into `--out`, which must not exist. It checks
//! the bundle and every artefact against the admission anchors in `--bundle-trust`, a
//! chunk at a time. Then it runs the load gate on the directory it wrote. If the model
//! does not verify, the directory is removed, so nothing unverified is left to serve.

use std::path::{Path, PathBuf};
use std::process::exit;

use attest::keystore::{create_private_dir, passphrase_file, PASSPHRASE_ENV, PASSPHRASE_FLAG};
use attest::{Keystore, KmsSigner, RootWrap, SigningBackend};
use bifrost_artefact::{generate_sbom, SbomComponent, BIFROST_SIG_ALG};
use bifrost_bundle::{
    import_streaming, pack_streaming_open_signed, BundleError, BundleHeader, BundleSigner,
    OpenArtefact, DEFAULT_CHUNK_SIZE,
};
use model_server::{
    digest_weights, parse_trust_key, probe, sign_manifest_file_with, sign_revocation_list_with,
    verify_revocation_list, HwProfile, Licence, LicencePolicy, ModelLoader, ModelManifest,
    VerifiedModel, WeightsFile, MANIFEST_FILE, VELDRIS_MODEL_SIG_ALG,
};
use pqc_agility::{OsRng, VerifyingKey};
use service_runtime::Args;

const USAGE: &str = "usage:
  mg-model keygen --out DIR [--key-id ID]
  mg-model sign   --weights FILE --id ID --family FAMILY --version V --quantisation Q
                  --licence SPDX --keystore FILE [--osi-approved] [--redistributable]
                  --sha256 HEX [--min-gpus N] [--min-vram-gb N] [--multinode] [--out FILE]
  mg-model verify --dir DIR --trust FILE
  mg-model pack   --dir DIR --model-trust FILE --keystore FILE --out FILE
  mg-model unpack --bundle FILE --bundle-trust FILE --model-trust FILE --out DIR
  mg-model rewrap --keystore FILE --keystore-passphrase-file OLD --new-passphrase-file NEW
  mg-model revoke --keystore FILE --list FILE (--add ID,.. | --remove ID,..)

rewrap changes the keystore's passphrase (the keys stay the same), keeping the original
as FILE.pre-rewrap to be destroyed once the new passphrase is in place.
revoke signs the next issue of a model revocation list (mimir-server's revoked.list),
adding or removing model ids; it takes --keystore-passphrase-file too.
keygen, sign and pack also take --keystore-passphrase-file FILE (default: the file
MIDGARD_KEYSTORE_PASSPHRASE_FILE names); the keystore's root is wrapped under it.";

/// The component kind a model's files travel as.
const MODEL_BUNDLE: &str = "model-bundle";

/// The signing keystore's file name.
const KEYSTORE_FILE: &str = "model-signing.keystore";
/// The exported trust key's file name.
const TRUST_FILE: &str = "model-signing.pub";

enum Failure {
    Usage(String),
    Run(String),
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = argv.split_first() else {
        eprintln!("{USAGE}");
        exit(2);
    };
    let result = match command.as_str() {
        "keygen" => parse(rest, &["out", "key-id", PASSPHRASE_FLAG], &[]).and_then(|a| keygen(&a)),
        "sign" => parse(
            rest,
            &[
                "weights",
                "id",
                "family",
                "version",
                "quantisation",
                "licence",
                "keystore",
                PASSPHRASE_FLAG,
                "min-gpus",
                "min-vram-gb",
                "sha256",
                "out",
            ],
            &["osi-approved", "redistributable", "multinode"],
        )
        .and_then(|a| sign(&a)),
        "verify" => parse(rest, &["dir", "trust"], &[]).and_then(|a| verify(&a)),
        "pack" => parse(
            rest,
            &["dir", "model-trust", "keystore", "out", PASSPHRASE_FLAG],
            &[],
        )
        .and_then(|a| pack(&a)),
        "unpack" => parse(rest, &["bundle", "bundle-trust", "model-trust", "out"], &[])
            .and_then(|a| unpack(&a)),
        "rewrap" => parse(
            rest,
            &["keystore", PASSPHRASE_FLAG, "new-passphrase-file"],
            &[],
        )
        .and_then(|a| rewrap(&a)),
        "revoke" => parse(
            rest,
            &["keystore", "list", "add", "remove", PASSPHRASE_FLAG],
            &[],
        )
        .and_then(|a| revoke(&a)),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            return;
        }
        other => Err(Failure::Usage(format!("unknown command {other:?}"))),
    };
    match result {
        Ok(message) => println!("{message}"),
        Err(Failure::Usage(e)) => {
            eprintln!("mg-model: {e}\n{USAGE}");
            exit(2);
        }
        Err(Failure::Run(e)) => {
            eprintln!("mg-model: {e}");
            exit(1);
        }
    }
}

fn parse(argv: &[String], valued: &[&str], flags: &[&str]) -> Result<Args, Failure> {
    Args::parse(argv, valued, flags).map_err(Failure::Usage)
}

/// The keystore passphrase: `--keystore-passphrase-file`, else the file
/// `MIDGARD_KEYSTORE_PASSPHRASE_FILE` names; with neither, a usage error naming both.
/// [VLD-ANB-MIDGARD-0007]
fn keystore_passphrase(args: &Args) -> Result<pqc_agility::SecretBytes, Failure> {
    let path = passphrase_file(
        args.get(PASSPHRASE_FLAG),
        std::env::var(PASSPHRASE_ENV).ok(),
    )
    .map_err(Failure::Usage)?;
    RootWrap::passphrase_from_file(&path).map_err(|e| Failure::Run(e.to_string()))
}

/// Sign the next issue of a model revocation list. (AMN-CRY-030) [VLD-ANB-MIDGARD-0057]
fn revoke(args: &Args) -> Result<String, Failure> {
    let list = Path::new(require(args, "list")?);
    let ids = |key: &str| -> Vec<String> {
        args.get(key)
            .map(|v| {
                v.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default()
    };
    let (add, remove) = (ids("add"), ids("remove"));
    if add.is_empty() == remove.is_empty() {
        return Err(Failure::Usage(
            "give exactly one of --add or --remove, with at least one id".into(),
        ));
    }
    let keystore_path = require(args, "keystore")?;
    let keystore = Keystore::read(
        Path::new(keystore_path),
        &RootWrap::Passphrase(&keystore_passphrase(args)?),
    )
    .map_err(|e| Failure::Run(format!("cannot open the keystore: {e}")))?;
    if keystore.alg != VELDRIS_MODEL_SIG_ALG {
        return Err(Failure::Run(format!(
            "{keystore_path} holds a {} key; revocation lists are signed with {}",
            keystore.alg.as_str(),
            VELDRIS_MODEL_SIG_ALG.as_str()
        )));
    }
    let signer = KmsSigner::new(
        keystore
            .into_signing_root()
            .map_err(|e| Failure::Run(format!("cannot unseal the signing key: {e}")))?,
    );
    // The list in force must be this key's: never re-sign what someone else wrote.
    let (issue, mut revoked) = match std::fs::read(list) {
        Ok(bytes) => {
            let current = verify_revocation_list(&bytes, signer.verifying_key())
                .map_err(|e| Failure::Run(format!("{}: {e}", list.display())))?;
            (current.issue, current.revoked)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (0, Default::default()),
        Err(e) => return Err(Failure::Run(format!("cannot read {}: {e}", list.display()))),
    };
    revoked.extend(add);
    for id in &remove {
        revoked.remove(id);
    }
    let text = sign_revocation_list_with(issue + 1, &revoked, &signer).map_err(Failure::Run)?;
    let tmp = list.with_extension("tmp");
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, list))
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", list.display())))?;
    Ok(format!(
        "wrote revocation list issue {} to {}: {} model id(s) revoked",
        issue + 1,
        list.display(),
        revoked.len()
    ))
}

fn require<'a>(args: &'a Args, key: &str) -> Result<&'a str, Failure> {
    args.require(key).map_err(Failure::Usage)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn keygen(args: &Args) -> Result<String, Failure> {
    let out = Path::new(require(args, "out")?);
    let key_id = args.get("key-id").unwrap_or("model-signing");
    if key_id.is_empty()
        || !key_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(Failure::Usage(
            "--key-id may hold only letters, digits, '-', '_' and '.'".into(),
        ));
    }
    let keystore_path = out.join(KEYSTORE_FILE);
    let trust_path = out.join(TRUST_FILE);
    for path in [&keystore_path, &trust_path] {
        if path.exists() {
            return Err(Failure::Run(format!(
                "{} exists; keygen never overwrites a key",
                path.display()
            )));
        }
    }
    // A new keystore's passphrase must be a strong one. (AMN-CRY-036)
    let passphrase = keystore_passphrase(args)?;
    attest::rewrap::check_new_passphrase(&passphrase).map_err(Failure::Run)?;
    // Owner-only from the moment it exists. (AMN-CRY-038)
    create_private_dir(out).map_err(|e| Failure::Run(e.to_string()))?;
    let wrap = RootWrap::Passphrase(&passphrase);
    let key = Keystore::generate(key_id, VELDRIS_MODEL_SIG_ALG, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot generate the signing key: {e}")))?;
    key.write(&keystore_path, &wrap, &mut OsRng)
        .map_err(|e| Failure::Run(format!("cannot write the keystore: {e}")))?;
    let anchor = key.export_verifying_key();
    std::fs::write(&trust_path, &anchor)
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", trust_path.display())))?;
    // The pairwise self-test: the keystore as written, read back from disk, signs a test
    // message through its custodian, and the exported trust key verifies it. A keypair
    // that fails is never left behind to sign anything. (AMN-CRY-038)
    if let Err(e) = keygen_self_test(&keystore_path, &wrap, &anchor) {
        let _ = std::fs::remove_file(&keystore_path);
        let _ = std::fs::remove_file(&trust_path);
        return Err(Failure::Run(format!(
            "the new key failed its self-test, and was removed: {e}"
        )));
    }
    Ok(format!(
        "wrote {} (keep it in staging) and {} (for mimir-server --model-trust)",
        keystore_path.display(),
        trust_path.display()
    ))
}

/// Read the keystore back, sign a test message through its custodian, and verify the
/// signature under the exported anchor, through the one acceptance decision.
/// (AMN-CRY-038)
fn keygen_self_test(keystore: &Path, wrap: &RootWrap, anchor: &str) -> Result<(), String> {
    let signer = KmsSigner::new(
        Keystore::read(keystore, wrap)
            .and_then(Keystore::into_signing_root)
            .map_err(|e| e.to_string())?,
    );
    let anchors = attest::TrustAnchors::parse(anchor)?;
    let (_, key) = anchors.iter().next().ok_or("no key was exported")?;
    let body = b"mg-model keygen self-test";
    let domain = attest::accept::MIMIR_MODEL_FILE;
    let signature = attest::accept::sign_with(&domain, body, &signer).map_err(|e| e.to_string())?;
    attest::accept::accept(&domain, body, key, &signature, &[VELDRIS_MODEL_SIG_ALG])
        .map_err(|e| e.to_string())
}

/// `rewrap`: the keystore under a new passphrase, the same keys, never overwritten in
/// place; the original is kept as `FILE.pre-rewrap`. (AMN-CRY-013) (AMN-CRY-036)
fn rewrap(args: &Args) -> Result<String, Failure> {
    let path = Path::new(require(args, "keystore")?);
    let old = keystore_passphrase(args)?;
    let new =
        attest::rewrap::new_passphrase_from_file(Path::new(require(args, "new-passphrase-file")?))
            .map_err(|e| Failure::Run(e.to_string()))?;
    let backup = attest::rewrap::rewrap_file(
        path,
        &RootWrap::Passphrase(&old),
        &RootWrap::Passphrase(&new),
        &mut OsRng,
    )
    .map_err(|e| Failure::Run(format!("cannot re-wrap {}: {e}", path.display())))?;
    Ok(format!(
        "re-wrapped {} under the new passphrase; the keys and the trust key are unchanged. \
         The original is kept as {}: destroy it, and every copy of the old passphrase, once \
         the new passphrase is in its place",
        path.display(),
        backup.display()
    ))
}

fn sign(args: &Args) -> Result<String, Failure> {
    let weights = Path::new(require(args, "weights")?);
    // Before anything is read: a digest nobody checked is never signed.
    // [VLD-ANB-MIDGARD-0028]
    let published = require(args, "sha256")?;
    let name = weights
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Failure::Usage("--weights must name a file".into()))?;
    let count = |key: &str| -> Result<u32, Failure> {
        match args.get(key) {
            None => Ok(0),
            Some(v) => v
                .parse()
                .map_err(|_| Failure::Usage(format!("--{key} must be a number"))),
        }
    };
    let hw = HwProfile {
        min_gpus: count("min-gpus")?,
        min_vram_gb: count("min-vram-gb")?,
        multinode: args.flag("multinode"),
    };
    let (id, family, version, quantisation, licence) = (
        require(args, "id")?,
        require(args, "family")?,
        require(args, "version")?,
        require(args, "quantisation")?,
        require(args, "licence")?,
    );
    let out = args
        .get("out")
        .map(PathBuf::from)
        .unwrap_or_else(|| weights.with_file_name(MANIFEST_FILE));
    if out.exists() {
        return Err(Failure::Run(format!(
            "{} exists; sign never overwrites a manifest",
            out.display()
        )));
    }

    let mut file = std::fs::File::open(weights)
        .map_err(|e| Failure::Run(format!("cannot open {}: {e}", weights.display())))?;
    let found = digest_weights(&mut file)
        .map_err(|e| Failure::Run(format!("cannot read {}: {e}", weights.display())))?;
    let format = found.format.ok_or_else(|| {
        Failure::Run(format!(
            "{} is neither GGUF nor safetensors; nothing else is signed",
            weights.display()
        ))
    })?;
    let digest = hex(&found.sha256);
    if !published.trim().eq_ignore_ascii_case(&digest) {
        return Err(Failure::Run(format!(
            "the weights' SHA-256 is {digest}, not the published {published}; nothing signed"
        )));
    }

    let keystore_path = require(args, "keystore")?;
    let keystore = Keystore::read(
        Path::new(keystore_path),
        &RootWrap::Passphrase(&keystore_passphrase(args)?),
    )
    .map_err(|e| Failure::Run(format!("cannot open the keystore: {e}")))?;
    if keystore.alg != VELDRIS_MODEL_SIG_ALG {
        return Err(Failure::Run(format!(
            "{keystore_path} holds a {} key; model manifests are signed with {}",
            keystore.alg.as_str(),
            VELDRIS_MODEL_SIG_ALG.as_str()
        )));
    }
    // Signed inside the custodian; the key is never copied out. (AMN-CRY-011)
    let signer = KmsSigner::new(
        keystore
            .into_signing_root()
            .map_err(|e| Failure::Run(format!("cannot unseal the signing key: {e}")))?,
    );

    let manifest = ModelManifest {
        id: id.to_string(),
        family: family.to_string(),
        version: version.to_string(),
        sha256: found.sha256,
        hw,
        licence: Licence {
            name: licence.to_string(),
            osi_approved: args.flag("osi-approved"),
            redistribution_ok: args.flag("redistributable"),
        },
        weights: Some(WeightsFile {
            name: name.to_string(),
            format,
            quantisation: quantisation.to_string(),
            size: found.size,
        }),
    };
    let text = sign_manifest_file_with(&manifest, &signer).map_err(Failure::Usage)?;
    std::fs::write(&out, text)
        .map_err(|e| Failure::Run(format!("cannot write {}: {e}", out.display())))?;
    Ok(format!(
        "signed {id} ({family}): {name}, {} bytes, {}, sha256 {digest} -> {}",
        found.size,
        format.as_str(),
        out.display()
    ))
}

/// Run the plane's load gate on a model directory, trusting the key in `trust_path`,
/// which must not be inside the directory: the anchor and the weights it vouches for
/// never share a writable location. [VLD-ANB-MIDGARD-0028]
fn load_gate(dir: &Path, trust_path: &str) -> Result<VerifiedModel, Failure> {
    let canonical = |path: &Path| {
        path.canonicalize()
            .map_err(|e| Failure::Run(format!("cannot use {}: {e}", path.display())))
    };
    if canonical(Path::new(trust_path))?.starts_with(canonical(dir)?) {
        return Err(Failure::Run(format!(
            "the trust file {trust_path} must not live inside the model directory {}: the \
             anchor and the weights it vouches for cannot share a writable location",
            dir.display()
        )));
    }
    let trust = std::fs::read_to_string(trust_path)
        .map_err(|e| format!("cannot read {trust_path}: {e}"))
        .and_then(|text| parse_trust_key(&text).map_err(|e| format!("{trust_path}: {e}")))
        .map_err(Failure::Run)?;
    ModelLoader::new(trust, LicencePolicy::default())
        .verify_dir(dir, &probe())
        .map_err(Failure::Run)
}

/// The Bifrost admission anchors (ML-DSA-65) in a trust-anchor file.
fn bundle_anchors(path: &str) -> Result<Vec<VerifyingKey>, Failure> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Failure::Run(format!("cannot read {path}: {e}")))?;
    let mut keys = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 3 {
            return Err(Failure::Run(format!(
                "{path}:{}: expected `<alg> <key-id> <hex>`",
                n + 1
            )));
        }
        if parts[0] == BIFROST_SIG_ALG.as_str() {
            let bytes = attest::hex::unhex(parts[2])
                .ok_or_else(|| Failure::Run(format!("{path}:{}: the key is not hex", n + 1)))?;
            keys.push(VerifyingKey::new(BIFROST_SIG_ALG, bytes));
        }
    }
    if keys.is_empty() {
        return Err(Failure::Run(format!(
            "{path} holds no {} anchor to verify a bundle with",
            BIFROST_SIG_ALG.as_str()
        )));
    }
    Ok(keys)
}

fn pack(args: &Args) -> Result<String, Failure> {
    let dir = Path::new(require(args, "dir")?);
    // Only a model that passes the load gate is packed.
    let mut model = load_gate(dir, require(args, "model-trust")?)?;
    let out = Path::new(require(args, "out")?);
    if out.exists() {
        return Err(Failure::Run(format!(
            "{} exists; pack never overwrites a bundle",
            out.display()
        )));
    }
    let keystore_path = require(args, "keystore")?;
    let keystore = Keystore::read(
        Path::new(keystore_path),
        &RootWrap::Passphrase(&keystore_passphrase(args)?),
    )
    .map_err(|e| Failure::Run(format!("cannot open the keystore: {e}")))?;
    if keystore.alg != BIFROST_SIG_ALG {
        return Err(Failure::Run(format!(
            "{keystore_path} holds a {} key; bundles are signed with the Bifrost admission \
             key ({})",
            keystore.alg.as_str(),
            BIFROST_SIG_ALG.as_str()
        )));
    }
    // Signed inside the custodian; the key is never copied out. (AMN-CRY-011)
    let signer = KmsSigner::new(
        keystore
            .into_signing_root()
            .map_err(|e| Failure::Run(format!("cannot unseal the signing key: {e}")))?,
    );

    let manifest = model.manifest.clone();
    let weights = manifest
        .weights
        .as_ref()
        .expect("a verified manifest names its weights file");
    let sbom = |name: &str| {
        generate_sbom(
            name,
            &manifest.version,
            MODEL_BUNDLE,
            vec![SbomComponent::new(&manifest.id, &manifest.version)],
        )
    };
    // Pack what was verified: the manifest bytes as they were read and checked, and the
    // weights through the handle they were hashed through. Each must still have its
    // verified digest, or nothing is signed. [MG-SEC-14]
    let manifest_digest = pqc_agility::hash::sha256(&model.manifest_bytes);
    let mut manifest_bytes = std::io::Cursor::new(model.manifest_bytes.clone());
    let weights_file = model
        .weights
        .file()
        .map_err(|e| Failure::Run(format!("cannot rewind the verified weights: {e}")))?;
    let mut artefacts = [
        OpenArtefact {
            id: MANIFEST_FILE.to_string(),
            version: manifest.version.clone(),
            component: MODEL_BUNDLE.to_string(),
            sbom: sbom(MANIFEST_FILE),
            payload: &mut manifest_bytes,
            expect_sha256: Some(manifest_digest),
        },
        OpenArtefact {
            id: weights.name.clone(),
            version: manifest.version.clone(),
            component: MODEL_BUNDLE.to_string(),
            sbom: sbom(&weights.name),
            payload: weights_file,
            expect_sha256: Some(manifest.sha256),
        },
    ];
    // A signed sequence, the time of packing, so an importer's floor refuses an older
    // bundle. (AMN-CRY-007)
    let header = BundleHeader {
        bundle_id: manifest.id.clone(),
        label: format!("{}@{}", manifest.id, manifest.version),
        sequence: attest::anchors::now(),
    };
    pack_streaming_open_signed(
        out,
        header,
        &mut artefacts,
        &BundleSigner::Custodian(&signer),
        DEFAULT_CHUNK_SIZE,
    )
    .map_err(|e| Failure::Run(format!("cannot pack {}: {e}", out.display())))?;
    Ok(format!(
        "packed {} ({}): {} and {} ({} bytes) -> {}",
        manifest.id,
        manifest.family,
        MANIFEST_FILE,
        weights.name,
        weights.size,
        out.display()
    ))
}

fn unpack(args: &Args) -> Result<String, Failure> {
    let bundle = require(args, "bundle")?;
    let out = Path::new(require(args, "out")?);
    if out.exists() {
        return Err(Failure::Run(format!(
            "{} exists; unpack writes a new directory",
            out.display()
        )));
    }
    let keys = bundle_anchors(require(args, "bundle-trust")?)?;
    let model_trust = require(args, "model-trust")?;

    // A key that did not sign the bundle is refused at its signature, before any
    // payload is read, so the next anchor is tried; any other refusal is final.
    let mut refused = None;
    let mut imported = None;
    for vk in &keys {
        match import_streaming(bundle, vk, Some(out)) {
            Ok(refs) => {
                imported = Some(refs);
                break;
            }
            Err(BundleError::BadBundleSignature) => refused = Some(BundleError::BadBundleSignature),
            Err(e) => {
                refused = Some(e);
                break;
            }
        }
    }
    let refs = imported.ok_or_else(|| {
        Failure::Run(format!(
            "bundle REJECTED: {}",
            refused.map_or_else(|| "no trust anchor".to_string(), |e| e.to_string())
        ))
    })?;

    // The bundle proves how the files travelled; the load gate proves what they are.
    match load_gate(out, model_trust) {
        Ok(model) => Ok(format!(
            "unpacked and verified {} ({}): {} artefact(s) from {bundle} -> {}",
            model.loaded.id,
            model.loaded.family,
            refs.len(),
            out.display()
        )),
        Err(Failure::Run(e) | Failure::Usage(e)) => {
            let _ = std::fs::remove_dir_all(out);
            Err(Failure::Run(format!(
                "the unpacked model does not verify, so {} was removed: {e}",
                out.display()
            )))
        }
    }
}

fn verify(args: &Args) -> Result<String, Failure> {
    let dir = Path::new(require(args, "dir")?);
    let model = load_gate(dir, require(args, "trust")?)?;
    let manifest = &model.manifest;
    let weights = manifest
        .weights
        .as_ref()
        .expect("a verified manifest names its weights file");
    Ok(format!(
        "verified {} ({}): {}, {} bytes, {}, sha256 {}",
        model.loaded.id,
        model.loaded.family,
        weights.name,
        weights.size,
        weights.format.as_str(),
        hex(&manifest.sha256)
    ))
}
