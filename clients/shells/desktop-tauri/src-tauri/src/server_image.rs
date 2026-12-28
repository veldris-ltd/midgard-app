//! Midgard's own Linux, fetched from the release and verified: the first half of the
//! "Prepare" step (docs/plans/2026-12-23-desktop-server-design.md, sections 2 and 4).
//! `[RC-33]` `[NFR-PQ-3]` `[AC-B-1]`
//!
//! The image and its three signed companions are downloaded into the app's own folder,
//! and kept only if all of this holds:
//!
//! - the release key compiled into this app (`deploy/trust/release-trust.pub`) signed
//!   them: `attest`, the one verifier the servers use;
//! - no trust bundle this computer has seen revokes that key;
//! - the signed provenance names this very file, so not the image for another processor;
//! - the signed bill of materials states this app's own release, so not an older image
//!   with a hole since closed. A signature alone says neither.
//!
//! Nothing is imported, installed or run here. Whoever imports the image verifies it
//! again first ([`verify`]).
//!
//! The release may be served by whoever holds its address, so nothing it says is
//! believed until it verifies. What it can still do is say there is no trust bundle; one
//! already seen here is kept, and goes on being applied.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use attest::trust_pin::{settle, Authenticated, HeldBundle};
use attest::TrustAnchors;
use serde::Serialize;
use tokio::io::AsyncWriteExt;

/// The app's folder for it, beside the app's other data.
pub const FOLDER: &str = "server-image";
/// The release this app belongs to (build.rs): the server it sets up is that release's.
const RELEASE: &str = env!("MIDGARD_RELEASE_VERSION");
/// The release's public key, as `get.sh` carries it.
const RELEASE_KEY: &str = include_str!("../../../../../deploy/trust/release-trust.pub");

/// The image is about 160 MB; a download is stopped, unread, well above that.
const MAX_IMAGE: u64 = 1024 * 1024 * 1024;
/// A signature, a bill of materials, a trust bundle.
const MAX_COMPANION: u64 = 32 * 1024 * 1024;
/// To connect, and between two pieces of an answer. A whole download has no limit.
const PATIENCE: Duration = Duration::from_secs(30);
/// GitHub answers a release download with one redirect.
const MAX_REDIRECTS: usize = 5;

const BUNDLE: &str = attest::trust_bundle::BUNDLE_FILE;
const HELD: &str = "release-trust.held";
/// `<image>` and what signs it, the small ones first: a release without the image is
/// found out before anything large is asked for.
const COMPANIONS: [&str; 3] = [".sig", ".att", ".sbom.cdx.json"];

/// ML-DSA verification holds large arrays on the stack (tools/mg-verify, `STACK_SIZE`).
const VERIFY_STACK: usize = 64 * 1024 * 1024;

/// Where getting the image has got to, as the window shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "kebab-case")]
pub enum Phase {
    Idle,
    /// Bytes so far, and of how many if the release said.
    Downloading {
        done: u64,
        total: Option<u64>,
    },
    Verifying,
    Ready {
        version: String,
        bytes: u64,
    },
    Failed {
        message: String,
    },
}

/// Where a release's files are, and which release they must be.
pub struct Source {
    base: String,
    version: String,
    anchors: Result<TrustAnchors, String>,
    /// Tests serve a release from this computer, over plain http.
    loopback: bool,
}

impl Source {
    /// This app's own release, on GitHub, under the key compiled in.
    pub fn release() -> Self {
        Source {
            base: format!(
                "https://github.com/veldris-ltd/midgard-app/releases/download/v{RELEASE}"
            ),
            version: RELEASE.to_string(),
            anchors: TrustAnchors::parse(RELEASE_KEY),
            loopback: false,
        }
    }
}

/// The addresses a download may come from: GitHub, and the store it sends one on to.
fn may_reach(url: &reqwest::Url, loopback: bool) -> bool {
    let host = url.host_str().unwrap_or_default();
    match url.scheme() {
        "https" => host == "github.com" || host.ends_with(".githubusercontent.com"),
        "http" => loopback && host == "127.0.0.1",
        _ => false,
    }
}

fn image_name(arch: &str) -> String {
    format!("midgard-host-wsl-{arch}.tar.gz")
}

/// Verify the image in `dir`, whole and unaltered since the release signed it, and the
/// one this app means. Every check is made again on each call; the size is returned.
fn verify(dir: &Path, held: &Path, name: &str, source: &Source) -> Result<u64, String> {
    let anchors = source.anchors.as_ref().map_err(Clone::clone)?;
    let path = |suffix: &str| dir.join(format!("{name}{suffix}"));
    let bundle_path = dir.join(BUNDLE);
    let mut given = Vec::new();
    if bundle_path.try_exists().map_err(|e| e.to_string())? {
        given.push(Authenticated::read(&bundle_path, anchors)?);
    }
    let bundle = settle(given, Some(&HeldBundle::at(held)), anchors)?;
    let image = path("");
    attest::verify_artefact_under(&image, anchors, bundle.as_ref()).map_err(|e| e.to_string())?;

    // The signature holds over these two as well, so what they say is the release's word.
    let read = |suffix: &str| -> Result<serde_json::Value, String> {
        let text = std::fs::read(path(suffix)).map_err(|e| e.to_string())?;
        serde_json::from_slice(&text).map_err(|e| e.to_string())
    };
    let signed_name = &read(".att")?["subject"][0]["name"];
    if signed_name != name {
        return Err(format!("it is signed as {signed_name}, not as {name}"));
    }
    let signed_version = &read(".sbom.cdx.json")?["metadata"]["component"]["version"];
    if *signed_version != *source.version {
        return Err(format!(
            "it is signed as version {signed_version}, not {}",
            source.version
        ));
    }
    std::fs::metadata(&image)
        .map(|m| m.len())
        .map_err(|e| e.to_string())
}

/// [`verify`], on a thread with the stack it needs.
async fn verify_apart(
    dir: PathBuf,
    held: PathBuf,
    name: String,
    source: Arc<Source>,
) -> Result<u64, String> {
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::Builder::new()
            .stack_size(VERIFY_STACK)
            .spawn(move || verify(&dir, &held, &name, &source))
            .map_err(|e| e.to_string())?
            .join()
            .map_err(|_| "the check stopped".to_string())?
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Why a file was not fetched.
enum Miss {
    /// The release has no such file.
    Absent,
    Other(String),
}

struct Downloader {
    client: reqwest::Client,
    source: Arc<Source>,
    dir: PathBuf,
}

impl Downloader {
    fn new(source: Arc<Source>, dir: PathBuf) -> Result<Self, String> {
        let loopback = source.loopback;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::custom(move |hop| {
                if hop.previous().len() > MAX_REDIRECTS || !may_reach(hop.url(), loopback) {
                    hop.error("the release sent the download somewhere else")
                } else {
                    hop.follow()
                }
            }))
            .connect_timeout(PATIENCE)
            .read_timeout(PATIENCE)
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            .user_agent("MidgardWindows/0.1")
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Downloader {
            client,
            source,
            dir,
        })
    }

    /// `file` of the release into the folder: under a name of its own until it is whole.
    async fn fetch(
        &self,
        file: &str,
        limit: u64,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<(), Miss> {
        let lost = |_| {
            Miss::Other(
                "The download stopped. Check this computer's internet connection, then try again."
                    .to_string(),
            )
        };
        let kept = |e: std::io::Error| Miss::Other(format!("The download could not be saved: {e}"));
        let url = reqwest::Url::parse(&format!("{}/{file}", self.source.base))
            .map_err(|e| Miss::Other(e.to_string()))?;
        if !may_reach(&url, self.source.loopback) {
            return Err(Miss::Other(format!("{url} is not the release's address")));
        }
        let mut answer = self.client.get(url).send().await.map_err(lost)?;
        match answer.status() {
            s if s.is_success() => {}
            reqwest::StatusCode::NOT_FOUND => return Err(Miss::Absent),
            s => {
                return Err(Miss::Other(format!(
                    "The release's address answered {}. Try again later.",
                    s.as_u16()
                )))
            }
        }
        let total = answer.content_length();
        let too_big = || Miss::Other(format!("{file} is far larger than it should be."));
        if total.is_some_and(|t| t > limit) {
            return Err(too_big());
        }
        let part = self.dir.join(format!("{file}.part"));
        let mut out = tokio::fs::File::create(&part).await.map_err(kept)?;
        let mut done = 0u64;
        progress(done, total);
        while let Some(piece) = answer.chunk().await.map_err(lost)? {
            done += piece.len() as u64;
            if done > limit {
                return Err(too_big());
            }
            out.write_all(&piece).await.map_err(kept)?;
            progress(done, total);
        }
        out.sync_all().await.map_err(kept)?;
        drop(out);
        tokio::fs::rename(&part, self.dir.join(file))
            .await
            .map_err(kept)
    }
}

/// The verified image for `arch` in `folder`, downloading it unless it is there already.
/// Its version's own folder holds nothing afterwards that did not verify.
async fn get(
    source: Arc<Source>,
    folder: PathBuf,
    arch: &str,
    tell: impl Fn(Phase) + Send + Sync,
) -> Result<u64, String> {
    let name = image_name(arch);
    let dir = folder.join(&source.version);
    let held = folder.join(HELD);
    let io = |e: std::io::Error| format!("The app's folder could not be used: {e}");
    let check = || verify_apart(dir.clone(), held.clone(), name.clone(), source.clone());

    if dir.join(&name).try_exists().map_err(io)? {
        tell(Phase::Verifying);
        if let Ok(bytes) = check().await {
            return Ok(bytes);
        }
    }
    // What is there did not verify, or is another release's: this app has no use for it.
    clear_versions(&folder).map_err(io)?;
    std::fs::create_dir_all(&dir).map_err(io)?;

    tell(Phase::Downloading {
        done: 0,
        total: None,
    });
    let from = Downloader::new(source.clone(), dir.clone())?;
    let quiet = |_, _| ();
    let words = |m: Miss| match m {
        Miss::Absent => format!(
            "Release {} has no server for Windows PCs. A later version of this app will.",
            source.version
        ),
        Miss::Other(m) => m,
    };
    for suffix in COMPANIONS {
        from.fetch(&format!("{name}{suffix}"), MAX_COMPANION, &quiet)
            .await
            .map_err(words)?;
    }
    // A release may have no trust bundle. One without its signature is refused below.
    match from.fetch(BUNDLE, MAX_COMPANION, &quiet).await {
        Err(Miss::Absent) => {}
        other => {
            other.map_err(words)?;
            from.fetch(&format!("{BUNDLE}.sig"), MAX_COMPANION, &quiet)
                .await
                .map_err(words)?;
        }
    }
    from.fetch(&name, MAX_IMAGE, &|done, total| {
        tell(Phase::Downloading { done, total })
    })
    .await
    .map_err(words)?;

    tell(Phase::Verifying);
    check().await.map_err(|why| {
        format!("The download is not Midgard's own and was deleted. Nothing was installed. ({why})")
    })
}

/// Delete one version's folder, if it is there. The held trust bundle is outside it.
fn clear(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Delete every version's folder. The held trust bundle, a file beside them, stays.
fn clear_versions(folder: &Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            clear(&entry.path())?;
        }
    }
    Ok(())
}

struct Inner {
    /// Which run may still speak: a cancelled one's last words are not heard.
    run: u64,
    phase: Phase,
    task: Option<(tauri::async_runtime::JoinHandle<()>, PathBuf)>,
    /// Held by whatever is using the folder, so a run waits for the one before to end.
    folder: Arc<tokio::sync::Mutex<()>>,
}

/// The app's one download of the image.
#[derive(Clone)]
pub struct ServerImage(Arc<Mutex<Inner>>);

impl ServerImage {
    pub fn new() -> Self {
        ServerImage(Arc::new(Mutex::new(Inner {
            run: 0,
            phase: Phase::Idle,
            task: None,
            folder: Arc::default(),
        })))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn phase(&self) -> Phase {
        self.inner().phase.clone()
    }

    fn tell(&self, run: u64, phase: Phase) {
        let mut me = self.inner();
        if me.run == run {
            me.phase = phase;
        }
    }

    /// Start, unless it is under way or done.
    pub fn start(&self, source: Source, folder: PathBuf, arch: &'static str) {
        let mut me = self.inner();
        if !matches!(me.phase, Phase::Idle | Phase::Failed { .. }) {
            return;
        }
        me.run += 1;
        let run = me.run;
        me.phase = Phase::Downloading {
            done: 0,
            total: None,
        };
        let dir = folder.join(&source.version);
        let version = source.version.clone();
        let all = self.clone();
        let to_clear = dir.clone();
        let turn = me.folder.clone();
        let task = tauri::async_runtime::spawn(async move {
            let _turn = turn.lock().await;
            let got = get(Arc::new(source), folder, arch, |p| all.tell(run, p)).await;
            let phase = match got {
                Ok(bytes) => Phase::Ready { version, bytes },
                Err(message) => {
                    let _ = clear(&to_clear);
                    Phase::Failed { message }
                }
            };
            all.tell(run, phase);
        });
        me.task = Some((task, dir));
    }

    /// Stop a download and delete what there is of it. The check that follows one is
    /// not stopped: it takes seconds and changes nothing.
    pub fn cancel(&self) {
        let mut me = self.inner();
        if !matches!(me.phase, Phase::Downloading { .. }) {
            return;
        }
        me.run += 1;
        me.phase = Phase::Idle;
        if let Some((task, dir)) = me.task.take() {
            task.abort();
            let mine = self.clone();
            let run = me.run;
            let turn = me.folder.clone();
            tauri::async_runtime::spawn(async move {
                let _ = task.await;
                let _turn = turn.lock().await;
                // Started again meanwhile: that run clears the folder itself.
                if mine.inner().run == run {
                    let _ = clear(&dir);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests;
