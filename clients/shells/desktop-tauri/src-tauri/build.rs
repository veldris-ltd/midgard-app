// Tauri's build step: checks tauri.conf.json and the capabilities, and embeds the
// Windows resources (icon, manifest). [RF-CL-5]
fn main() {
    tauri_build::build()
}
