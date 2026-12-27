//! Watching the space left where a service keeps its state. A full volume does not stop
//! a service: it goes on answering, and refuses whatever it can no longer write or
//! audit. So the space is a metric, and running low is logged while there is still time
//! to enlarge the volume. [RC-33]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use telemetry::{Logger, MetricsRegistry, StdoutJsonSink};

/// How often the space is measured.
pub const VOLUME_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// A volume with less than this share of its space left, in percent, is low.
pub const LOW_SPACE_PERCENT: u64 = 20;
/// Measurements between two warnings while the volume stays low: a day.
const WARN_EVERY: u64 = 86_400 / VOLUME_CHECK_INTERVAL.as_secs();

/// The space of the volume that holds a path, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeSpace {
    pub size: u64,
    /// What the service may still write.
    pub available: u64,
}

impl VolumeSpace {
    /// Whether less than [`LOW_SPACE_PERCENT`] is left.
    pub fn is_low(self) -> bool {
        u128::from(self.available) * 100 < u128::from(self.size) * u128::from(LOW_SPACE_PERCENT)
    }
}

/// The space of the volume that holds `path`.
#[cfg(unix)]
pub fn volume_space(path: &Path) -> std::io::Result<VolumeSpace> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: a NUL-terminated path and an out-pointer to a statvfs, both live here.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: statvfs returned 0, so it filled the struct in.
    let stat = unsafe { stat.assume_init() };
    // The fields' widths differ between Unix targets.
    #[allow(clippy::unnecessary_cast)]
    let (unit, blocks, available) = (
        stat.f_frsize as u64,
        stat.f_blocks as u64,
        stat.f_bavail as u64,
    );
    Ok(VolumeSpace {
        size: blocks.saturating_mul(unit),
        available: available.saturating_mul(unit),
    })
}

/// The space of the volume that holds `path`: not measured off Unix.
#[cfg(not(unix))]
pub fn volume_space(_: &Path) -> std::io::Result<VolumeSpace> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Measure the volume that holds `state_dir` now and every [`VOLUME_CHECK_INTERVAL`],
/// for as long as the process runs: `state_volume_size_bytes` and
/// `state_volume_available_bytes` in `metrics`, and a warning in the log when it runs
/// low and once a day while it stays so.
pub fn watch_volume(service: &str, state_dir: &Path, metrics: Arc<MetricsRegistry>) {
    metrics.describe(
        "state_volume_size_bytes",
        "Size of the volume the service keeps its state on.",
    );
    metrics.describe(
        "state_volume_available_bytes",
        "Space left on the volume the service keeps its state on.",
    );
    let (service, dir): (String, PathBuf) = (service.to_string(), state_dir.to_path_buf());
    let mut low_for = 0;
    let mut measure = move || {
        let logger = Logger::new(&service, &StdoutJsonSink);
        // An unmeasured volume has no gauge, which an alert on absence catches.
        let Ok(space) = volume_space(&dir) else {
            return;
        };
        metrics.set_gauge("state_volume_size_bytes", &[], space.size as f64);
        metrics.set_gauge("state_volume_available_bytes", &[], space.available as f64);
        if !space.is_low() {
            low_for = 0;
            return;
        }
        if low_for % WARN_EVERY == 0 {
            logger.warn(
                "the state volume is running out of space: enlarge it before it is full",
                &[
                    ("dir", &dir.display().to_string()),
                    ("available_bytes", &space.available.to_string()),
                    ("size_bytes", &space.size.to_string()),
                ],
            );
        }
        low_for += 1;
    };
    measure();
    std::thread::spawn(move || loop {
        std::thread::sleep(VOLUME_CHECK_INTERVAL);
        measure();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_is_under_a_fifth() {
        let space = |available| VolumeSpace {
            size: 1000,
            available,
        };
        assert!(!space(200).is_low());
        assert!(space(199).is_low());
        assert!(space(0).is_low());
        let vast = VolumeSpace {
            size: u64::MAX,
            available: u64::MAX,
        };
        assert!(!vast.is_low());
    }

    #[cfg(unix)]
    #[test]
    fn a_volume_is_measured_into_the_metrics() {
        let dir = std::env::temp_dir();
        let space = volume_space(&dir).unwrap();
        assert!(space.size > 0 && space.available <= space.size);
        assert!(volume_space(Path::new("/no/such/dir")).is_err());

        let metrics = Arc::new(MetricsRegistry::new());
        watch_volume("test", &dir, metrics.clone());
        let text = metrics.render();
        assert!(text.contains("state_volume_size_bytes "), "{text}");
        assert!(text.contains("state_volume_available_bytes "), "{text}");
    }
}
