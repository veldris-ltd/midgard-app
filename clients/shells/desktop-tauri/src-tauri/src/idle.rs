//! The idle lock: five minutes without the user's input, and the app saves, signs out of
//! the gateway and locks, as the Mac app's `IdleLock` (300 s). `[FR-C-9]` `[RF-CL-5]`
//!
//! The pages report input (`touch`, at most every few seconds); a timer here checks
//! twice a minute. Time is measured on both the monotonic clock and the wall clock, and
//! the lock comes when either says the timeout has passed: the wall clock keeps counting
//! while the PC sleeps, so a laptop closed with a minute left locks as soon as it
//! wakes, as the Mac's continuous clock does. A locked app has no timer to run out.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// How long without input before the app locks.
pub const TIMEOUT: Duration = Duration::from_secs(300);

/// How often the timer looks.
pub const CHECK_EVERY: Duration = Duration::from_secs(30);

/// When the user last did something.
pub struct Idle {
    last: Mutex<(Instant, SystemTime)>,
    timeout: Duration,
}

impl Idle {
    /// The app's idle timer: [`TIMEOUT`], or in a debug build `MIDGARD_IDLE_SECONDS`
    /// (so the lock can be checked without waiting five minutes).
    pub fn new() -> Self {
        let debug = cfg!(debug_assertions)
            .then(|| {
                std::env::var("MIDGARD_IDLE_SECONDS")
                    .ok()?
                    .parse::<u64>()
                    .ok()
            })
            .flatten();
        Self::with_timeout(debug.map_or(TIMEOUT, Duration::from_secs))
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Idle {
            last: Mutex::new((Instant::now(), SystemTime::now())),
            timeout,
        }
    }

    /// The user did something (or just signed in).
    pub fn touch(&self) {
        *self.last.lock().unwrap_or_else(|p| p.into_inner()) = (Instant::now(), SystemTime::now());
    }

    /// Whether the timeout has passed since the last input, by either clock. A wall
    /// clock set back is ignored (the monotonic clock still counts).
    pub fn expired(&self) -> bool {
        let (at, wall) = *self.last.lock().unwrap_or_else(|p| p.into_inner());
        at.elapsed() >= self.timeout || wall.elapsed().is_ok_and(|e| e >= self.timeout)
    }

    /// How long the timer waits between looks: twice a minute, or sooner for a short
    /// debug timeout.
    pub fn check_every(&self) -> Duration {
        CHECK_EVERY
            .min(self.timeout / 4)
            .max(Duration::from_secs(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timer_runs_out_after_the_timeout_and_input_restarts_it() {
        let idle = Idle::with_timeout(Duration::from_millis(60));
        assert!(!idle.expired());
        std::thread::sleep(Duration::from_millis(80));
        assert!(idle.expired(), "no input for longer than the timeout");
        idle.touch();
        assert!(!idle.expired(), "input starts it again");
        assert_eq!(Idle::new().timeout, TIMEOUT, "five minutes, as on the Mac");
        assert_eq!(Idle::new().check_every(), CHECK_EVERY);
    }
}
