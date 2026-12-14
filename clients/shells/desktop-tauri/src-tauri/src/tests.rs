//! What the webview may reach, read from the files Tauri builds from. [RF-CL-5]
//! [AC-RF-CL-5b]

use std::path::Path;

fn json(rel: &str) -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The permissions the main window's webview holds: one `allow-<command>` per app
/// command, and nothing else.
fn allowed() -> Vec<String> {
    crate::commands::COMMANDS
        .iter()
        .map(|c| format!("allow-{}", c.replace('_', "-")))
        .collect()
}

/// The commands `build.rs` declares to Tauri (only those get a permission at all).
fn declared_in_build_rs() -> Vec<String> {
    let text =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs")).unwrap();
    let start = text
        .find("const COMMANDS")
        .expect("build.rs lists COMMANDS");
    let list = &text[start..text[start..].find("];").unwrap() + start];
    list.lines()
        .filter_map(|l| l.trim().strip_prefix('"'))
        .filter_map(|l| l.split('"').next())
        .map(str::to_string)
        .collect()
}

#[test]
fn build_rs_declares_exactly_the_commands_the_host_registers() {
    let ours: Vec<String> = crate::commands::COMMANDS
        .iter()
        .map(|c| c.to_string())
        .collect();
    assert_eq!(declared_in_build_rs(), ours);
    let main =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).unwrap();
    for c in crate::commands::COMMANDS {
        assert!(
            main.contains(&format!("commands::{c},")),
            "main.rs registers {c}"
        );
    }
    assert_eq!(
        main.matches("commands::").count(),
        ours.len(),
        "main.rs registers no other command"
    );
}

#[test]
fn the_webview_may_invoke_only_the_allow_listed_permissions() {
    let caps = std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(caps.len(), 1, "exactly one capability file: {caps:?}");
    let cap = json("capabilities/default.json");
    assert_eq!(cap["windows"], serde_json::json!(["main"]));
    let granted: Vec<String> = cap["permissions"]
        .as_array()
        .expect("permissions is a list")
        .iter()
        .map(|p| {
            p.as_str()
                .expect("each permission is named, not a scoped object")
                .to_string()
        })
        .collect();
    assert!(
        granted.iter().all(|p| !p.contains(':')),
        "no permission of Tauri's own or a plugin's (core:…, dialog:…): {granted:?}"
    );
    assert_eq!(
        granted,
        allowed(),
        "the capability grants exactly the allow-list"
    );
}

#[test]
fn the_window_loads_only_the_app_and_talks_only_to_the_host() {
    let conf = json("tauri.conf.json");
    assert_eq!(conf["identifier"], "io.veldris.midgard");
    assert_eq!(
        conf["app"]["withGlobalTauri"], false,
        "no global Tauri object in pages"
    );
    assert!(
        conf.get("plugins").is_none(),
        "no plugins: {}",
        conf["plugins"]
    );
    let csp = conf["app"]["security"]["csp"]
        .as_str()
        .expect("a CSP is set");
    for directive in [
        "default-src 'self'",
        "script-src 'self'",
        "worker-src 'self'",
        "object-src 'none'",
        "frame-ancestors 'none'",
    ] {
        assert!(csp.contains(directive), "the CSP has {directive:?}: {csp}");
    }
    assert!(!csp.contains("unsafe-eval"), "no eval: {csp}");
    // Inline style only, as the web consoles' own policy allows it
    // (deploy/installer/console.security-headers.conf): the design system renders
    // <style> elements for its keyframes. Never inline script.
    let directive = |name: &str| {
        csp.split(';')
            .map(str::trim)
            .find(|d| d.starts_with(&format!("{name} ")))
            .unwrap_or_else(|| panic!("a {name}: {csp}"))
            .to_string()
    };
    assert_eq!(directive("script-src"), "script-src 'self'");
    assert_eq!(directive("style-src"), "style-src 'self' 'unsafe-inline'");
    // The only remote sources are the three public map tile paths Heimdall's public
    // build fetches (products/heimdall/ui/src/tiles/publicHosts.ts), in connect-src
    // alone: no host is reachable whole, and no other directive names one. [FR-H-1]
    let connect = csp
        .split(';')
        .map(str::trim)
        .find(|d| d.starts_with("connect-src"))
        .expect("a connect-src");
    assert_eq!(
        connect,
        "connect-src 'self' ipc: http://ipc.localhost \
         https://s3.amazonaws.com/elevation-tiles-prod/terrarium/ \
         https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless_3857/default/g/ \
         https://tiles.versatiles.org/tiles/osm/"
    );
    let elsewhere: Vec<&str> = csp
        .split(';')
        .map(str::trim)
        .filter(|d| !d.starts_with("connect-src") && d.contains("https:"))
        .collect();
    assert!(
        elsewhere.is_empty(),
        "no remote origin outside connect-src: {elsewhere:?}"
    );
    let hosts = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../products/heimdall/ui/src/tiles/publicHosts.ts"),
    )
    .unwrap();
    for (origin, prefix) in [
        (
            "https://s3.amazonaws.com",
            "/elevation-tiles-prod/terrarium/",
        ),
        (
            "https://tiles.maps.eox.at",
            "/wmts/1.0.0/s2cloudless_3857/default/g/",
        ),
        ("https://tiles.versatiles.org", "/tiles/osm/"),
    ] {
        assert!(
            hosts.contains(&format!("origin: '{origin}'"))
                && hosts.contains(&format!("pathPrefix: '{prefix}'")),
            "the CSP's tile path {origin}{prefix} is the one Heimdall fetches"
        );
    }
}
