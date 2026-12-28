//! Midgard for Windows: the Tauri host. [RF-CL-5] [FR-C-1] [DD-6]
//!
//! One window over the shared client core (docs/plans/2026-12-09-windows-client-design.md).
//! The host owns the core's `MidgardClient` (`session`), the Windows key root
//! (`key_root`: the TPM, or DPAPI where there is none) and the files it keeps
//! (`store`), and offers the webview exactly the commands in `commands`, each granted
//! by name in `capabilities/default.json`.
//!
//! `midgard --smoke` is the CI start check, run on the real window and the real core:
//! once the app's page has loaded it signs the first persona in, then opens each of the
//! six consoles in turn and waits until that console has read from the core (the
//! session's read count rises); it exits 0 when all six have, 2 if the first page never
//! loads, and 3 naming the console that did not read within `SMOKE_TIMEOUT`. Nothing
//! else differs from a normal start.

// A release build is a GUI app with no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod idle;
mod key_root;
mod live;
mod presence;
mod server_check;
mod server_image;
mod server_plan;
mod session;
mod store;
mod userdata;

use std::time::Duration;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tauri::webview::PageLoadEvent;
use tauri::Manager;

/// How long `--smoke` waits for the first page, and then for each console to read.
const SMOKE_TIMEOUT: Duration = Duration::from_secs(60);

/// The consoles, each its own page beside the app's (ui/dist/<product>/).
const CONSOLES: [&str; 6] = ["midgard", "heimdall", "forge", "mimir", "bifrost", "admin"];

/// The start check's walk through the consoles, on its own thread: sign in, then open
/// each console and wait for it to read through the core.
fn smoke_walk(app: tauri::AppHandle) {
    let session = app.state::<session::Session>();
    let persona = match session.personas().first() {
        Some(p) => p.id.clone(),
        None => {
            eprintln!("midgard --smoke: no persona to sign in");
            std::process::exit(3);
        }
    };
    if let Err(e) = session.sign_in(&persona) {
        eprintln!("midgard --smoke: signing in as {persona} failed: {e}");
        std::process::exit(3);
    }
    let Some(window) = app.get_webview_window("main") else {
        eprintln!("midgard --smoke: no main window");
        std::process::exit(3);
    };
    for product in CONSOLES {
        let before = session.reads();
        let url = match window.url().and_then(|u| {
            u.join(&format!("/{product}/index.html"))
                .map_err(tauri::Error::InvalidUrl)
        }) {
            Ok(u) => u,
            Err(e) => {
                eprintln!("midgard --smoke: no URL for {product}: {e}");
                std::process::exit(3);
            }
        };
        if let Err(e) = window.navigate(url) {
            eprintln!("midgard --smoke: opening {product} failed: {e}");
            std::process::exit(3);
        }
        let started = std::time::Instant::now();
        while session.reads() == before {
            if started.elapsed() > SMOKE_TIMEOUT {
                eprintln!("midgard --smoke: {product} did not read from the core within {SMOKE_TIMEOUT:?}");
                std::process::exit(3);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Let the console's first screen finish its reads before moving on.
        std::thread::sleep(Duration::from_millis(1500));
        println!(
            "midgard --smoke: {product} read {} collection(s) through the core",
            session.reads() - before
        );
    }
    let _ = session.lock();
    println!("midgard --smoke: all six consoles read through the core");
    app.exit(0);
}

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
    let first_load = Arc::new(AtomicBool::new(false));
    if smoke {
        let loaded = first_load.clone();
        std::thread::spawn(move || {
            std::thread::sleep(SMOKE_TIMEOUT);
            if !loaded.load(Ordering::SeqCst) {
                eprintln!("midgard --smoke: the page did not load within {SMOKE_TIMEOUT:?}");
                std::process::exit(2);
            }
        });
    }
    tauri::Builder::default()
        .setup(|app| {
            let dir = app.path().app_local_data_dir()?;
            let session = session::Session::open(&dir, device())
                .map_err(|e| format!("the client core could not start: {e}"))?;
            app.manage(session);
            app.manage(live::LiveState::new());
            app.manage(userdata::UserData::new());
            app.manage(idle::Idle::new());
            app.manage(server_image::ServerImage::new());
            // The idle lock: five minutes without input, and the app signs out of the
            // gateway and locks; each page then finds the client locked and returns to
            // sign-in. [FR-C-9]
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    let every = handle.state::<idle::Idle>().check_every();
                    tokio::time::sleep(every).await;
                    let expired = handle.state::<idle::Idle>().expired();
                    if expired && handle.state::<session::Session>().persona().is_some() {
                        handle.state::<live::LiveState>().disconnect().await;
                        handle.state::<userdata::UserData>().stop(&handle);
                        let _ = handle.state::<session::Session>().lock();
                    }
                }
            });
            // Windows Hello's prompt is owned by the Midgard window.
            #[cfg(windows)]
            if let Some(hwnd) = app.get_webview_window("main").and_then(|w| w.hwnd().ok()) {
                presence::set_window(hwnd.0 as isize);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::data_source,
            commands::enrolled,
            commands::enrol,
            commands::personas,
            commands::collections,
            commands::sign_in,
            commands::persona,
            commands::switch_persona,
            commands::lock,
            commands::status,
            commands::set_offline,
            commands::sync_now,
            commands::rows,
            commands::request_action,
            commands::action_status,
            commands::gateway_status,
            commands::connect_gateway,
            commands::disconnect_gateway,
            commands::user_data,
            commands::import_data,
            commands::remove_imported_data,
            commands::save_feed,
            commands::remove_feed,
            commands::follow_feeds,
            commands::user_layers,
            commands::data_chip,
            commands::dismiss_invite,
            commands::touch,
            commands::reset_device,
            commands::server_check,
            commands::server_plan,
            commands::server_image,
            commands::server_image_fetch,
            commands::server_image_cancel,
        ])
        .on_page_load(move |webview, payload| {
            if smoke
                && payload.event() == PageLoadEvent::Finished
                && !first_load.swap(true, Ordering::SeqCst)
            {
                println!("midgard --smoke: {} loaded", payload.url());
                let app = webview.app_handle().clone();
                std::thread::spawn(move || smoke_walk(app));
            }
        })
        .run(tauri::generate_context!())
        .expect("the Midgard window could not start");
}

#[cfg(test)]
mod tests;
