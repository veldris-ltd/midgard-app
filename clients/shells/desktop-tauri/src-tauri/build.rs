// Tauri's build step: checks tauri.conf.json and the capabilities, generates one
// permission per app command listed here (each `allow-<command>`; anything not listed
// cannot be granted), and embeds the Windows resources (icon, manifest).
// The list is commands::COMMANDS; src/tests.rs keeps the two equal. [RF-CL-5] [FR-C-1]
// [AC-RF-CL-5b]
const COMMANDS: &[&str] = &[
    "data_source",
    "enrolled",
    "enrol",
    "personas",
    "collections",
    "sign_in",
    "persona",
    "switch_persona",
    "lock",
    "status",
    "set_offline",
    "sync_now",
    "rows",
    "request_action",
    "action_status",
    "gateway_status",
    "connect_gateway",
    "disconnect_gateway",
    "user_data",
    "import_data",
    "remove_imported_data",
    "save_feed",
    "remove_feed",
    "follow_feeds",
    "user_layers",
    "data_chip",
    "dismiss_invite",
    "touch",
    "reset_device",
    "server_check",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("the Tauri build step failed");
}
