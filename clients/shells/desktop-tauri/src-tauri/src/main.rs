//! Midgard for Windows: the Tauri host. [RF-CL-5] [FR-C-1] [DD-6]
//!
//! One window over the shared client core (docs/plans/2026-12-09-windows-client-design.md).
//! The host owns the core's `MidgardClient` (`session`), the Windows key root
//! (`key_root`: the TPM, or DPAPI where there is none) and the files it keeps
//! (`store`), and offers the webview exactly the commands in `commands`, each granted
//! by name in `capabilities/default.json`.
//!
//! `midgard --smoke` is the CI start check: it opens the window, waits for the page to
//! finish loading, and exits 0; if the page has not loaded within `SMOKE_TIMEOUT` it
//! exits 2. Nothing else differs from a normal start.

// A release build is a GUI app with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod key_root;
mod session;
mod store;

use std::time::Duration;

use tauri::webview::PageLoadEvent;
use tauri::Manager;

/// How long `--smoke` waits for the first page load before failing.
const SMOKE_TIMEOUT: Duration = Duration::from_secs(60);

/// The device, for the core's inference tier: physical memory, and no accelerator the
/// client uses yet (on-device inference is RF-CL-9).
fn device() -> midgard_client_ffi::DeviceInfo {
    midgard_client_ffi::DeviceInfo {
        ram_mb: memory_mb(),
        has_accelerator: false,
    }
}

#[cfg(windows)]
fn memory_mb() -> u32 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a zeroed struct with its length set, as the call requires.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a valid out-pointer.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return 0;
    }
    u32::try_from(m.ullTotalPhys / (1024 * 1024)).unwrap_or(u32::MAX)
}

#[cfg(not(windows))]
fn memory_mb() -> u32 {
    0
}

fn main() {
    let smoke = std::env::args().skip(1).any(|a| a == "--smoke");
    if smoke {
        std::thread::spawn(|| {
            std::thread::sleep(SMOKE_TIMEOUT);
            eprintln!("midgard --smoke: the page did not load within {SMOKE_TIMEOUT:?}");
            std::process::exit(2);
        });
    }
    tauri::Builder::default()
        .setup(|app| {
            let dir = app.path().app_local_data_dir()?;
            let session = session::Session::open(&dir, device())
                .map_err(|e| format!("the client core could not start: {e}"))?;
            app.manage(session);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::data_source,
            commands::personas,
            commands::collections,
            commands::sign_in,
            commands::switch_persona,
            commands::lock,
            commands::status,
            commands::set_offline,
            commands::sync_now,
            commands::rows,
            commands::request_action,
            commands::action_status,
        ])
        .on_page_load(move |webview, payload| {
            if smoke && payload.event() == PageLoadEvent::Finished {
                println!("midgard --smoke: {} loaded", payload.url());
                webview.app_handle().exit(0);
            }
        })
        .run(tauri::generate_context!())
        .expect("the Midgard window could not start");
}

#[cfg(test)]
mod tests;
