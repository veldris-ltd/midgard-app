//! The device owner's presence before the core's keys open: Windows Hello (face,
//! fingerprint or PIN) over the Midgard window, asked before every `unseal`, for both
//! key roots, as the Mac app asks for Touch ID or the password (`DeviceOwnerPresence`,
//! and the Secure Enclave key's `.userPresence`). `[FR-C-9]` `[DD-6]` `[AC-RF-CL-5d]`
//!
//! Refused or cancelled, the keys stay sealed and the core reports "Unlock cancelled.".
//! With no Windows Hello for this user, the keys stay sealed and the user is told how
//! to set it up (as the Mac refuses a Mac without a password).
//!
//! A debug build skips the prompt when `MIDGARD_NO_PROMPT=1` is set, for the start-up
//! check and the accessibility audit on CI runners, which have no Windows Hello (the
//! Mac app's `NoPrompt`, under UI testing in debug builds only). A release build always
//! asks.

use std::sync::atomic::{AtomicIsize, Ordering};

use midgard_client_ffi::KeyRootError;

/// What the prompt says.
pub const REASON: &str = "Unlock Midgard on this device";

/// The window the prompt sits over (an `HWND`), once the app has one.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Remember the app's window, so the prompt is owned by it.
pub fn set_window(hwnd: isize) {
    WINDOW.store(hwnd, Ordering::SeqCst);
}

/// The words for Windows Hello not being set up for this user.
pub const NOT_SET_UP: &str = "Windows Hello is not set up for this Windows account. Set up a PIN, face or fingerprint in Settings > Accounts > Sign-in options, then sign in again.";

/// Ask the device owner; `Ok` only when Windows Hello verified them.
pub fn confirm() -> Result<(), KeyRootError> {
    if skipped() {
        return Ok(());
    }
    platform::confirm(REASON, WINDOW.load(Ordering::SeqCst))
}

/// Unit tests, and a debug build run with `MIDGARD_NO_PROMPT=1`.
fn skipped() -> bool {
    cfg!(test)
        || (cfg!(debug_assertions) && std::env::var("MIDGARD_NO_PROMPT").is_ok_and(|v| v == "1"))
}

#[cfg(windows)]
mod platform {
    use midgard_client_ffi::KeyRootError;
    use windows::core::{factory, HSTRING};
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows_future::IAsyncOperation;

    fn unavailable(detail: impl Into<String>) -> KeyRootError {
        KeyRootError::PlatformUnavailable {
            detail: detail.into(),
        }
    }

    pub(super) fn confirm(reason: &str, window: isize) -> Result<(), KeyRootError> {
        let availability = UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|op| op.get())
            .map_err(|e| unavailable(format!("Windows Hello: {e}")))?;
        match availability {
            UserConsentVerifierAvailability::Available => {}
            UserConsentVerifierAvailability::DeviceBusy => {
                return Err(unavailable("Windows Hello is busy. Try again in a moment."))
            }
            _ => return Err(unavailable(super::NOT_SET_UP)),
        }
        let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()
            .map_err(|e| unavailable(format!("Windows Hello: {e}")))?;
        // SAFETY: `window` is the app's own top-level window handle (or null, and Windows
        // then centres the prompt), and the message is a valid HSTRING for the call.
        let op: IAsyncOperation<UserConsentVerificationResult> = unsafe {
            interop
                .RequestVerificationForWindowAsync(HWND(window as *mut _), &HSTRING::from(reason))
        }
        .map_err(|e| unavailable(format!("Windows Hello: {e}")))?;
        match op
            .get()
            .map_err(|e| unavailable(format!("Windows Hello: {e}")))?
        {
            UserConsentVerificationResult::Verified => Ok(()),
            UserConsentVerificationResult::Canceled => Err(KeyRootError::UserCancelled),
            UserConsentVerificationResult::RetriesExhausted => Err(unavailable(
                "Windows Hello refused: too many attempts. Try again later.",
            )),
            UserConsentVerificationResult::DeviceBusy => {
                Err(unavailable("Windows Hello is busy. Try again in a moment."))
            }
            UserConsentVerificationResult::DisabledByPolicy => Err(unavailable(
                "Windows Hello is turned off by your organisation's policy.",
            )),
            _ => Err(unavailable(super::NOT_SET_UP)),
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use midgard_client_ffi::KeyRootError;

    pub(super) fn confirm(_: &str, _: isize) -> Result<(), KeyRootError> {
        Err(KeyRootError::PlatformUnavailable {
            detail: "Windows Hello needs Windows".into(),
        })
    }
}
