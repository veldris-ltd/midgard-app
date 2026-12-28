//! Releases served from this computer and signed with throwaway keys. `[RC-33]`
//! `[NFR-PQ-3]`

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use attest::{KeyEntry, KeyStatus, KmsSigner, Provenance, SigningBackend, TrustBundle};
use pqc_agility::{OsRng, SigId};

use super::*;

const VERSION: &str = "1.2.3";
const IMAGE: &[u8] = b"Midgard's own Linux, for the tests";

type Signer = KmsSigner<kms::SoftwareSigningRoot>;
type Files = BTreeMap<String, Vec<u8>>;

/// Signing holds large arrays on the stack, as verifying does.
fn deep<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(VERIFY_STACK)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

/// A folder of the test's own, gone afterwards.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("mg-server-image-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn signer(id: &str) -> Signer {
    KmsSigner::new(
        kms::SoftwareSigningRoot::generate(
            pqc_agility::backend::fips::provider(),
            id,
            SigId::MlDsa87,
            &mut OsRng,
        )
        .unwrap(),
    )
}

fn anchors(s: &Signer) -> TrustAnchors {
    let mut a = TrustAnchors::new();
    a.insert(s.key_id(), s.verifying_key().clone());
    a
}

/// An image and its companions as the release signs them, under `name` and `version`.
fn signed(s: &Signer, name: &str, version: &str) -> Files {
    let scratch = Scratch::new();
    let image = scratch.0.join(name);
    std::fs::write(&image, IMAGE).unwrap();
    std::fs::write(
        attest::sbom::sbom_path(&image),
        format!(
            r#"{{"bomFormat":"CycloneDX","specVersion":"1.5","version":1,
            "metadata":{{"component":{{"type":"application","name":"{name}","version":"{version}"}}}},
            "components":[{{"type":"library","name":"bash","version":"5","purl":"pkg:deb/ubuntu/bash@5"}}]}}"#
        ),
    )
    .unwrap();
    attest::sign_artefact(&image, None, s, &Provenance::default()).unwrap();
    std::fs::read_dir(&scratch.0)
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(&p).unwrap())
        })
        .collect()
}

/// The image this app wants, signed as it should be, and the key to trust.
fn good() -> (Files, TrustAnchors) {
    deep(|| {
        let s = signer("release");
        (signed(&s, &image_name("x86_64"), VERSION), anchors(&s))
    })
}

/// Serve `files`; `slow` keeps back the end of the image until the app hangs up.
fn serve(files: Files, slow: bool) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            count.fetch_add(1, Ordering::SeqCst);
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default();
            let file = path.trim_start_matches('/');
            if let Some(to) = files.get(&format!("redirect {file}")) {
                let to = String::from_utf8_lossy(to);
                let _ = write!(stream, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let Some(body) = files.get(file) else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            if slow && file.ends_with(".tar.gz") {
                let _ = stream.write_all(&body[..body.len() / 2]);
                let _ = stream.read(&mut byte);
                continue;
            }
            let _ = stream.write_all(body);
        }
    });
    (base, asked)
}

fn source(base: &str, anchors: TrustAnchors) -> Source {
    Source {
        base: base.to_string(),
        version: VERSION.to_string(),
        anchors: Ok(anchors),
        loopback: true,
    }
}

/// Start, and wait for the end of it.
fn run(folder: &Path, from: Source) -> Phase {
    let image = ServerImage::new();
    image.start(from, folder.to_path_buf(), "x86_64");
    wait(&image, |p| {
        matches!(p, Phase::Ready { .. } | Phase::Failed { .. })
    })
}

fn wait(image: &ServerImage, done: impl Fn(&Phase) -> bool) -> Phase {
    let started = Instant::now();
    loop {
        let p = image.phase();
        if done(&p) {
            return p;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "still {p:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn failure(p: Phase) -> String {
    match p {
        Phase::Failed { message } => message,
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// The version's folder is gone: nothing that did not verify stays behind.
fn nothing_kept(folder: &Path) {
    assert!(
        !folder.join(VERSION).exists(),
        "a refused download was kept"
    );
}

#[test]
fn a_good_image_is_kept_and_not_fetched_twice() {
    let (files, trust) = good();
    let dir = Scratch::new();
    let (base, asked) = serve(files, false);
    // Left by an earlier version of the app: replaced, not kept beside the new one.
    let older = dir.0.join("1.2.2");
    std::fs::create_dir_all(&older).unwrap();
    std::fs::write(older.join(image_name("x86_64")), b"older").unwrap();
    let ready = Phase::Ready {
        version: VERSION.to_string(),
        bytes: IMAGE.len() as u64,
    };
    assert_eq!(run(&dir.0, source(&base, trust.clone())), ready);
    assert!(!older.exists(), "an older image was kept");
    let image = dir.0.join(VERSION).join(image_name("x86_64"));
    assert_eq!(std::fs::read(&image).unwrap(), IMAGE);
    let before = asked.load(Ordering::SeqCst);
    assert_eq!(run(&dir.0, source(&base, trust.clone())), ready);
    assert_eq!(asked.load(Ordering::SeqCst), before, "asked again");

    // Changed on this computer since: noticed, and fetched afresh.
    std::fs::write(&image, b"something else").unwrap();
    assert_eq!(run(&dir.0, source(&base, trust)), ready);
    assert_eq!(std::fs::read(&image).unwrap(), IMAGE);
}

#[test]
fn an_altered_file_is_refused_and_deleted() {
    let (files, trust) = good();
    for file in files.keys().cloned().collect::<Vec<_>>() {
        let mut bad = files.clone();
        let bytes = bad.get_mut(&file).unwrap();
        let last = bytes.len() - 3;
        bytes[last] ^= 1;
        let dir = Scratch::new();
        let (base, _) = serve(bad, false);
        let why = failure(run(&dir.0, source(&base, trust.clone())));
        assert!(why.contains("not Midgard's own"), "{file}: {why}");
        nothing_kept(&dir.0);
    }
}

#[test]
fn another_key_another_file_and_another_version_are_refused() {
    let name = image_name("x86_64");
    let (other_key, wrong_arch, older, trust) = deep(move || {
        let s = signer("release");
        // The other processor's image, handed over under this one's name.
        let arm = image_name("aarch64");
        let wrong_arch: Files = signed(&s, &arm, VERSION)
            .into_iter()
            .map(|(f, b)| (f.replace(&arm, &name), b))
            .collect();
        (
            signed(&signer("release"), &name, VERSION),
            wrong_arch,
            signed(&s, &name, "1.2.2"),
            anchors(&s),
        )
    });
    for (files, says) in [
        (other_key, "not Midgard's own"),
        (
            wrong_arch,
            "it is signed as \"midgard-host-wsl-aarch64.tar.gz\"",
        ),
        (older, "it is signed as version \"1.2.2\", not 1.2.3"),
    ] {
        let dir = Scratch::new();
        let (base, _) = serve(files, false);
        let why = failure(run(&dir.0, source(&base, trust.clone())));
        assert!(why.contains(says), "{why}");
        nothing_kept(&dir.0);
    }
}

#[test]
fn a_revoked_key_stays_revoked_when_the_release_stops_saying_so() {
    // Two release keys; a bundle signed by the second revokes the first.
    let (mut files, trust) = deep(|| {
        let (old, new) = (signer("old"), signer("new"));
        let mut trust = anchors(&old);
        trust.merge(anchors(&new)).unwrap();
        let entry = |s: &Signer, status: KeyStatus| {
            let key = KeyEntry {
                key_id: s.key_id().to_string(),
                alg: s.verifying_key().alg(),
                fingerprint: attest::trust_bundle::fingerprint(s.verifying_key()),
                not_before: 0,
                not_after: 4_102_444_800,
                status,
            };
            (key.key_id.clone(), key)
        };
        let revoked = KeyStatus::Revoked {
            at: 1,
            reason: "key-compromise".to_string(),
        };
        let text = TrustBundle {
            version: 1,
            issued: 1,
            keys: [entry(&new, KeyStatus::Active), entry(&old, revoked)].into(),
            signed_by: None,
        }
        .render();
        let sig = TrustBundle::sign(text.as_bytes(), &new).unwrap();
        let mut files = signed(&old, &image_name("x86_64"), VERSION);
        files.insert(BUNDLE.to_string(), text.into_bytes());
        files.insert(format!("{BUNDLE}.sig"), sig);
        (files, trust)
    });
    let dir = Scratch::new();
    let (base, _) = serve(files.clone(), false);
    let why = failure(run(&dir.0, source(&base, trust.clone())));
    assert!(why.contains("not Midgard's own"), "{why}");
    nothing_kept(&dir.0);

    files.remove(BUNDLE);
    files.remove(&format!("{BUNDLE}.sig"));
    let (base, _) = serve(files.clone(), false);
    let why = failure(run(&dir.0, source(&base, trust.clone())));
    assert!(why.contains("not Midgard's own"), "{why}");

    // Elsewhere, where that bundle was never seen, the image is good: it was the bundle.
    let fresh = Scratch::new();
    let (base, _) = serve(files, false);
    assert!(matches!(
        run(&fresh.0, source(&base, trust)),
        Phase::Ready { .. }
    ));
}

#[test]
fn a_release_without_the_image_says_so() {
    let (_, trust) = good();
    let dir = Scratch::new();
    let (base, _) = serve(Files::new(), false);
    let why = failure(run(&dir.0, source(&base, trust)));
    assert_eq!(
        why,
        "Release 1.2.3 has no server for Windows PCs. A later version of this app will."
    );
    nothing_kept(&dir.0);
}

#[test]
fn a_download_sent_elsewhere_is_not_followed() {
    let (mut files, trust) = good();
    let name = image_name("x86_64");
    let (elsewhere, asked) = serve(files.clone(), false);
    // The same bytes, on this computer but not under the address that is allowed.
    let there = elsewhere.replace("127.0.0.1", "localhost");
    files.insert(format!("redirect {name}"), format!("{there}/{name}").into());
    let dir = Scratch::new();
    let (base, _) = serve(files, false);
    failure(run(&dir.0, source(&base, trust)));
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    nothing_kept(&dir.0);
}

#[test]
fn cancel_stops_the_download_and_keeps_nothing() {
    let (files, trust) = good();
    let dir = Scratch::new();
    let (slow, _) = serve(files.clone(), true);
    let image = ServerImage::new();
    image.start(source(&slow, trust.clone()), dir.0.clone(), "x86_64");
    let half = (IMAGE.len() / 2) as u64;
    wait(
        &image,
        |p| matches!(p, Phase::Downloading { done, total: Some(_) } if *done == half),
    );
    image.cancel();
    assert_eq!(image.phase(), Phase::Idle);
    let started = Instant::now();
    while dir.0.join(VERSION).exists() {
        assert!(started.elapsed() < Duration::from_secs(10), "still there");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        image.phase(),
        Phase::Idle,
        "a stopped download is not heard"
    );

    // Stopped and started again at once: the second is not disturbed by the first.
    image.start(source(&slow, trust.clone()), dir.0.clone(), "x86_64");
    wait(
        &image,
        |p| matches!(p, Phase::Downloading { done, .. } if *done == half),
    );
    image.cancel();
    let (base, _) = serve(files, false);
    image.start(source(&base, trust), dir.0.clone(), "x86_64");
    let end = wait(&image, |p| {
        matches!(p, Phase::Ready { .. } | Phase::Failed { .. })
    });
    assert!(matches!(end, Phase::Ready { .. }), "{end:?}");
    image.cancel();
    assert!(
        matches!(image.phase(), Phase::Ready { .. }),
        "nothing to stop"
    );
}

#[test]
fn only_the_release_and_its_store_are_reached() {
    let may = |u: &str| may_reach(&reqwest::Url::parse(u).unwrap(), false);
    assert!(may(&Source::release().base));
    assert!(may("https://release-assets.githubusercontent.com/x"));
    for no in [
        "http://github.com/x",
        "https://github.com.example.org/x",
        "https://evilgithubusercontent.com/x",
        "http://127.0.0.1/x",
        "file:///C:/x",
    ] {
        assert!(!may(no), "{no}");
    }
}

#[test]
fn this_app_asks_for_its_own_release_under_the_real_key() {
    let s = Source::release();
    assert!(s
        .base
        .ends_with(&format!("/releases/download/v{}", s.version)));
    assert!(s.version.starts_with(|c: char| c.is_ascii_digit()));
    assert_eq!(s.anchors.unwrap().len(), 1);
}
