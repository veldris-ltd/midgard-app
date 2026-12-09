//! Midgard for Windows: the Tauri host. [RF-CL-5] [FR-C-1] [DD-6]
//!
//! Phase W0 (docs/plans/2026-12-09-windows-client-design.md): one window showing the
//! placeholder page, no commands and no plugins. The core, the key root and the
//! allow-listed commands arrive in W1, the consoles in W2.
//!
//! `midgard --smoke` is the CI start check: it opens the window, waits for the page to
//! finish loading, and exits 0; if the page has not loaded within `SMOKE_TIMEOUT` it
//! exits 2. Nothing else differs from a normal start.

// A release build is a GUI app with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::time::Duration;

use tauri::webview::PageLoadEvent;
use tauri::Manager;

/// How long `--smoke` waits for the first page load before failing.
const SMOKE_TIMEOUT: Duration = Duration::from_secs(60);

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
