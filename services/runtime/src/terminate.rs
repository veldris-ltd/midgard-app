//! Noticing that the orchestrator wants the process to stop. Without a handler the first
//! process of a container ignores `SIGTERM`, so Kubernetes waits out its grace period
//! and then kills it. [RC-33]

use std::sync::atomic::{AtomicBool, Ordering};

static REQUESTED: AtomicBool = AtomicBool::new(false);

/// Whether the process has been asked to stop. Only [`on_terminate`] makes one, so a
/// service that has one has a loop that looks at it.
#[derive(Debug, Clone, Copy)]
pub struct Terminate(());

impl Terminate {
    /// Whether `SIGTERM` or `SIGINT` has arrived.
    pub fn requested(self) -> bool {
        REQUESTED.load(Ordering::Relaxed)
    }
}

/// Take over `SIGTERM` and `SIGINT`: from now on they only set the flag the caller's
/// loop must look at. Off Unix they keep their usual effect.
pub fn on_terminate() -> std::io::Result<Terminate> {
    #[cfg(unix)]
    {
        extern "C" fn note(_: libc::c_int) {
            // Storing to an atomic is all a signal handler does here: it is safe in one.
            REQUESTED.store(true, Ordering::Relaxed);
        }
        let handler = note as extern "C" fn(libc::c_int);
        for signal in [libc::SIGTERM, libc::SIGINT] {
            // SAFETY: a valid signal number and a handler that only stores to a static
            // atomic, which is async-signal-safe.
            let was = unsafe { libc::signal(signal, handler as libc::sighandler_t) };
            if was == libc::SIG_ERR {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(Terminate(()))
}
