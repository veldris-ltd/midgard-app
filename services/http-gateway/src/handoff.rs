//! Moving a session to another app of the same server. [RC-37] [AC-RF-IAM-2d]
//! [VLD-ANB-MIDGARD-0021]
//!
//! Each app is a page of its own and keeps its session in memory, so a session must be
//! carried from one page to the next through the browser. What is carried is a code, not
//! the token: random, good for one app, once, and for [`HANDOFF_TTL`] seconds. Left
//! behind in the browser by a page that never opened, it is worth nothing. Codes are held
//! in memory by their hash, one to a session; a restart forgets them, and the person
//! signs in again.

use std::collections::BTreeMap;

use pqc_agility::hash::sha256;
use pqc_agility::{OsRng, Rng};

use crate::hex_encode;

/// How long a page has to open and take the session, in seconds.
pub const HANDOFF_TTL: u64 = 15;
/// The most codes held at once; past it the oldest goes.
const MAX_CODES: usize = 1024;
/// The apps a session can be moved to.
const APPS: &[&str] = &["midgard", "heimdall", "forge", "mimir", "bifrost"];

/// Codes waiting to be taken, by the SHA-256 of each.
#[derive(Default)]
pub(crate) struct Handoffs(BTreeMap<[u8; 32], Waiting>);

struct Waiting {
    app: String,
    /// The session's token, and its id.
    token: String,
    session: [u8; 16],
    expires: u64,
}

impl Handoffs {
    /// A code that opens `app` with `token`, whose id is `session`, in place of any
    /// the session had: `None` for an app there is not.
    pub fn leave(&mut self, app: &str, token: &str, session: [u8; 16], now: u64) -> Option<String> {
        if !APPS.contains(&app) {
            return None;
        }
        self.0
            .retain(|_, w| w.expires > now && w.session != session);
        if self.0.len() >= MAX_CODES {
            let oldest = self
                .0
                .iter()
                .min_by_key(|(_, w)| w.expires)
                .map(|(k, _)| *k);
            oldest.and_then(|k| self.0.remove(&k));
        }
        let mut bytes = [0u8; 32];
        OsRng.fill(&mut bytes);
        let code = hex_encode(&bytes);
        self.0.insert(
            sha256(code.as_bytes()),
            Waiting {
                app: app.to_string(),
                token: token.to_string(),
                session,
                expires: now + HANDOFF_TTL,
            },
        );
        Some(code)
    }

    /// The token `code` was given for. The code is spent whatever the answer.
    pub fn take(&mut self, app: &str, code: &str, now: u64) -> Option<String> {
        self.0
            .remove(&sha256(code.as_bytes()))
            .filter(|w| w.app == app && w.expires > now)
            .map(|w| w.token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_bounded_and_one_to_a_session() {
        // [AC-RF-IAM-2d]
        let mut held = Handoffs::default();
        let session = |n: usize| {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&(n as u64).to_be_bytes());
            id
        };
        let first = held.leave("mimir", "a", session(0), 100).unwrap();
        let again = held.leave("heimdall", "a", session(0), 100).unwrap();
        assert_eq!(held.take("mimir", &first, 100), None);
        assert_eq!(held.take("heimdall", &again, 100).as_deref(), Some("a"));
        assert_eq!(held.leave("admin", "a", session(0), 100), None);
        for n in 0..MAX_CODES + 5 {
            held.leave("mimir", "a", session(n), 100).unwrap();
        }
        assert_eq!(held.0.len(), MAX_CODES);
        // The next one after they expire clears them.
        held.leave("mimir", "a", session(0), 100 + HANDOFF_TTL)
            .unwrap();
        assert_eq!(held.0.len(), 1);
    }
}
