# Windows client: design

Date: 2026-12-09. Base: `dev` at `9f210c75` (the contents of `main` at `97fea6b7`).
Sources: SAD_09 RF-CL-5, `clients/shells/README.md`, `clients/shells/desktop-tauri/manifest.toml`,
`clients/shells/apple/README.md`, `clients/ffi`, `sdk/ts/src/client.ts`,
`clients/demo/tools/extract-fixtures.mjs`.

## Goal

A Midgard client for Windows, published on the Microsoft Store, that does what the
macOS and iPhone apps do. Those apps went live on the App Store in December 2026.

What the Windows app must show:

- the six consoles;
- the sample workspace from the signed release's demo data;
- Heimdall's MAP and 3D views with public map tiles (the Maps edition);
- Your Data: imported files and user feeds;
- an optional connection to a gateway (the LIVE chips).

As on Apple, every key, store, sync and policy decision belongs to the Rust core (KDD-1).

**Owner requirement (9 Dec 2026): the same app as on the Mac.** The Windows client starts and works as the Mac apps do. At start the user chooses between connecting to a live server (a gateway) and exploring the sample data, and every Mac feature is there, the full Heimdall 3D included. Where this design and the Mac apps differ in behaviour, the Mac apps decide: W4 follows their start-up (`AppModel`) and live connection (`UserData/LiveGateway.swift`, the core's gateway functions).

## Decisions

| Decision | Choice | Source |
|---|---|---|
| Shell technology | Tauri 2.x: a Rust host and a WebView2 window | User, 9 Dec; RF-CL-5; `desktop-tauri/manifest.toml` |
| Screens | The six existing React consoles (`products/*/ui`), not re-drawn | User, 9 Dec |
| Core binding | Native Rust link to `midgard-client-ffi`'s `MidgardClient`, the façade the Apple apps use, called as plain Rust; UniFFI is not involved | KDD-1, DD-6 |
| Webview ↔ core | A fixed allow-list of Tauri commands, one per `MidgardClient` method the consoles need; nothing else is reachable | AC-RF-CL-5b |
| Edition | Maps only, like the Apple apps (no demonstration banner; the data chip names the sample workspace) | Apple owner decisions, 23 and 25 Nov |
| Distribution | Microsoft Store, as an MSIX for x64 and ARM64; the Store signs it | User, 9 Dec (Partner Center account exists) |
| Branch | `clients_windows` from `dev`; signed commits; PRs to `dev` as usual | |

Still open for the owner:

- the Store product name: "Midgard", as on Apple?
- the minimum Windows version: Windows 11, or also Windows 10 22H2;
- the privacy policy URL: the Apple listing's?

## 1. Structure

`clients/shells/desktop-tauri/` becomes the app:

```
clients/shells/desktop-tauri/
  Cargo.toml, Cargo.lock    its own Cargo workspace (see "Build and supply chain")
  src-tauri/                the Rust host: main.rs, commands.rs, key_root.rs, tauri.conf.json,
                            capabilities/ (the IPC allow-list)
  ui/                       the React host app: console switcher, status row, Your Data,
                            About; imports the six consoles' routes
  packaging/                AppxManifest.xml, Store assets, make-msix.ps1
  manifest.toml, accessibility.toml, audits/   (existing)
```

**Three layers, as on Apple:**

1. **The core**, unchanged: `midgard-client-core` through `clients/ffi`'s `MidgardClient`. This is the same code and the same tests the Apple apps rely on. It provides:
   - the demo enclosure and sample data;
   - the sealed, clearance-scoped cache;
   - sync, and actions with their human gates;
   - imports and feeds;
   - the gateway connection.
2. **The Rust host** (`src-tauri`). It owns one `MidgardClient` and exposes each method the consoles need as one Tauri command. Rows cross as JSON: `MidgardClient::collection_json` (added in W1, plain Rust, not exported through UniFFI) decodes each row strictly as its read model and filters it by clearance, exactly as the typed `collection_rows` the Apple apps call, then gives the JSON it decoded. A test checks the two agree row for row in every collection. Every command and every webview capability is listed in `capabilities/`, and nothing else is enabled: no shell, no unscoped file-system access, no HTTP plugin.
3. **The UI.** These are the existing consoles, given a new `@midgard/sdk` transport called `CoreGateway`. The host app around them provides:
   - the console switcher;
   - the status row: data chip, persona, offline, sync and lock;
   - Your Data and About.

**Why the consoles can run on the core unchanged.** The demo fixtures were extracted from the consoles' own mocks, one `GatewayClient` read per core collection: the table `C` in `clients/demo/tools/extract-fixtures.mjs`, about 52 collections. `CoreGateway` runs that table in reverse:

- each read calls `collection_rows(<collection>)` and returns what the mock returned;
- each action goes through `request_action` and `action_status`, so its human gates and audit are the core's.

The screens are therefore the web suite's screens, the same ones the Apple apps re-create, and their data is the core's.

## 2. Key custody (AC-RF-CL-5d)

`clients/ffi::KeyRoot` (`seal`, `unseal`, `hardware_backed`) is implemented in `src-tauri/src/key_root.rs` (as built in W1):

1. **A TPM-backed key.** A non-exportable RSA-2048 key in the Microsoft Platform Crypto Provider (NCrypt), persisted for the Windows user as "Veldris Midgard data key root". `seal` is RSA-OAEP (SHA-256) under it, `unseal` runs inside the TPM, and `hardware_backed()` is true.
2. **No usable TPM:** the data key is sealed with DPAPI (`CryptProtectData`, bound to the user, with the app's own entropy), and `hardware_backed()` is false.

The kind is chosen at enrolment and recorded with the sealed keys, so a later start uses the same one. The core then reports the floor it actually gets: the custody chip says hardware-wrapped only on the TPM path, and a test checks that. The minimum documented for the Store build is the TPM path; on a machine without one, the app says so and never claims more than it has.

**User presence:** in W1, `unseal` doesn't prompt. W5 adds Windows Hello consent (`UserConsentVerifier`) before `unseal`, where Windows Hello is set up. Until then, unlocking needs only the signed-in Windows user, which is DPAPI's and the TPM key's own binding.

**What the Apple apps keep in the Keychain** is kept in the app's local data folder, sealed with DPAPI for the user, so it can't be edited or copied in from elsewhere without failing to open:
- the key root's kind;
- the sealed keys;
- each persona's kept state generation, which the rollback check rests on.

The persona state files are sealed by the core. Each is written first, then its generation, as on Apple.

## 3. Heimdall MAP and 3D (Maps edition)

The Heimdall console is built with `VITE_HEIMDALL_TILE_SOURCE=public`, like the Apple Maps edition, and its existing controls all stay:

- the allow-lists;
- the size and decode limits;
- the worker time-outs;
- the camera-driven tile pause.

The app's content security policy allows connections only to the app itself and the three public tile paths `tiles/publicHosts.ts` fetches (each origin with its path prefix, not the whole host), plus, from W4, the gateway the user connects. A test keeps the CSP's tile paths equal to `publicHosts.ts`. Whatever the residual-risk register says about the `public` build applies to this app as well, and the Store listing says that map tiles are fetched from those hosts.

## 4. Windows integration and accessibility (AC-RF-CL-5e)

- **Integration:** one window with native menus, multi-window where a console opens one, native notifications for completed actions, and the app's own folder under `%LOCALAPPDATA%\Packages\…` (MSIX).
- **Accessibility:** the consoles' accessibility is already audited in the browser (axe, WCAG 2.1 AA). It's checked again in WebView2 with:
  - Narrator;
  - keyboard-only use;
  - Windows high-contrast themes.
- **CI audit:** the `desktop-tauri` audit job in `shell-audit.yml` (the Tauri webview with axe, `clients/shells/tools/tauri-webview-axe.sh`) starts recording real results for each release (gate B, RC-49).

## 5. Build and supply chain

- **Its own Cargo workspace.** Tauri brings a large crate graph (400 crates), and on Linux it needs WebKitGTK, which the offline toolchain image doesn't have. So the app is a separate Cargo workspace in `clients/shells/desktop-tauri` with its own `Cargo.lock`, built only on Windows. From W1 it depends on `clients/core` and `clients/ffi` by path, so the main workspace, its `vendor/` and the `--network none` gate don't change.
- **Pinned by its lockfile, not vendored** (as built in W0). Vendoring the app's crates would add about 610 MB to the repository, most of it the Windows API crates. Instead the crates come from crates.io, pinned by `Cargo.lock`'s checksums and built with `--locked`, the way `pnpm-lock.yaml` pins the consoles' packages.
- **`cargo.sh`.** The repository's `.cargo/config.toml` replaces crates.io with the main `vendor/`, and a nested config can't undo that. So every Cargo command for the app goes through `clients/shells/desktop-tauri/cargo.sh`, which runs Cargo from outside the repository on the app's manifest.
- **Scanned like everything else.** The `windows-client-scan` job fetches the app's crates into a git-ignored `vendor/`, then runs the repository's own `mg-sbom` and `mg-scan` over them, with the same licence policy and advisory snapshots. In pull requests it runs in PR mode, as the main workspace's scan does. A release of the app (W6) needs it to pass in full: any licence not on the allow-list, and any advisory, is a decision for the owner.
- **Toolchain:** the app's own pinned Rust 1.98.1 (`clients/shells/desktop-tauri/rust-toolchain.toml`, with both Windows targets), newer than the server's 1.82 (owner decision, 9 Dec 2026). Until W6 the app used 1.82, with `idna_adapter` held at 1.1.0; some fixes needed Rust 1.88 (`time` ≥ 0.3.47, and `plist` 1.10 with `quick-xml` 0.41).
  - The lock is resolved with Cargo's MSRV-aware resolver (`cargo-config.toml`), so every crate declares 1.98 or earlier.
  - The licences the scan refused, by the same decision: Zlib is on the allow-list (permissive, like ISC), and the five MPL-2.0 crates (`cssparser`, `cssparser-macros`, `selectors`, `dtoa-short`, `option-ext`) are exceptions in `supply-chain/licences.toml`, as UniFFI's are: used unmodified, named with their source in the package's `ThirdPartyNotices.txt`, expiring 2027-06-09.
- **CI:** the `windows-client` workflow on `windows-latest` (x64 from W0; ARM64, cross-built, from W6):
  - builds the host and the UI;
  - runs the Rust and UI tests;
  - smoke-tests the app headless: it starts, unlocks the sample workspace, reads one collection from every console, then quits;
  - builds both MSIX packages.

## 6. Packaging and the Store

- **MSIX, built in two steps:**
  1. `tauri build --no-bundle` builds the app.
  2. `packaging/make-msix.ps1` lays it out with `AppxManifest.xml` and runs `makeappx`, once per architecture, then bundles both.

  Tauri's own bundler makes MSI or NSIS installers, not MSIX.
- **Capabilities:** `runFullTrust`, which a Tauri desktop app needs, and `internetClient` for the tiles and the gateway.
- **Signing:**
  - the Store signs the MSIX it publishes;
  - a sideload or test package is signed with a test certificate kept outside the repository.
- **Checks before submitting:**
  - the Windows App Certification Kit;
  - a clean install, first run, lock and unlock, uninstall and reinstall, on both architectures.
- **The Store listing** (the owner's, in Partner Center):
  - the reserved name;
  - the privacy policy URL;
  - the age rating;
  - screenshots;
  - the description, which says the data shown is a sample workspace until the user imports their own or connects a gateway.

## 7. Phases

| Phase | Delivers | Done when |
|---|---|---|
| W0 | The app's workspace and Tauri skeleton, vendored and scanned; the `windows` CI workflow | An empty window builds and starts on CI and here, and the scan passes |
| W1 | The host with `MidgardClient`, the Windows `KeyRoot` and the command allow-list | Rust tests enrol, unlock, read every collection, request an action and lock; the IPC allow-list test passes |
| W2 | `CoreGateway` in `@midgard/sdk`, and the host UI (switcher, status row, About) | All six consoles render the sample workspace in the app; the SDK's tests cover every mapped read. *As built:* `@midgard/sdk/core` (six gateways, method for method); each console's `VITE_GATEWAY=core` build under a shared `CoreAppBar`; the app's own sign-in page (`@midgard/desktop-host`); `build-ui.sh`; `midgard --smoke` signs in and walks all six consoles, each reading through the core |
| W3 | Heimdall MAP and 3D with public tiles, under the CSP | Tiles load from the three hosts only; the tile pause and limits work in WebView2. *As built:* Heimdall built with `VITE_HEIMDALL_TILE_SOURCE=public`; `connect-src` names `'self'` and the three tile path prefixes and nothing else; `style-src` is `'self' 'unsafe-inline'` as the web consoles' own policy (the design system's keyframe `<style>` elements); checked in the running app with `tools/heimdall-tiles-check.mjs` (vector tiles on MAP, terrain and EOX imagery on the 3D globe, no violation) and `tools/webview-check.mjs` (all six consoles, no error or violation) |
| W4a | The Mac apps' start-up and the live gateway | *As built:* "Set up this device" (naming the key root), then "Sign in" to the organisation's server or "Explore the sample workspace" (the sample personas), as the Mac's EnrolView, SignInView and PersonaPickerView. The host makes every gateway request (live.rs, the port of LiveGateway, LiveRoutes and UserHTTP): an origin allow-list, https or loopback http only, no redirects, 15 s, TLS 1.2+ with Windows' trust store (native-tls/Schannel), 8 MiB; the token in the host's memory only, the password dropped after the login. While live, Midgard's collections and verbs go to the gateway (decoded by the core, `gateway_json_rows`), Admin's are "not served", every other console stays the sample workspace; the app bar shows LIVE · host (and "Midgard only" elsewhere), the gateway's subject and Disconnect; Lock signs out of the gateway. Checked end to end against `http-gateway --dev` |
| W4b | Your Data | Importing files, removing imports, feeds and their Heimdall layers work as on Apple, and the Mac's sample-workspace invitation. *As built:* the app's Your Data page (from the app bar, and the invitation's "Connect your data") in the Mac's words: the signed sample data, the gateway, imported files and feeds. Files are read in the window and handed to the host by name and text; the core checks them all or none, seals and audits the import; the host keeps the sealed copy, then its generation (DPAPI-sealed, never lowered), restores it after every sign-in and refuses an older copy as a rollback; removal is audited and raises the generation before deleting the copy. Feeds (`userdata.rs`, the port of UserDataModel) are checked by the core's address rule, put on the host's allow-list, polled with no credential only while Heimdall is open, parsed by the core and listed in Heimdall's Feeds as UNVERIFIED. Heimdall's 2D, MAP and 3D views draw each observation file, feed and positioned imported type as its own switchable layer, in a neutral tone apart from the signed tracks, with its own panel and tooltip. The chip reads SAMPLE WORKSPACE + IMPORTED; the invitation shows until dismissed (kept) or until the user's own data or a gateway is there. Checked in the running app: an import through the file picker, its layers on all three views, a feed served on this device, restore after a restart, removal, and the invitation's return and dismissal |
| W5 | Windows integration and accessibility | Narrator, keyboard and high-contrast checks pass; the `desktop-tauri` CI audit records a pass. *As built so far:* Windows Hello (face, fingerprint or PIN) over the Midgard window before every unseal, for both key roots, as the Mac asks for Touch ID or the password (`presence.rs`; refused or cancelled, the keys stay sealed; no Windows Hello, the user is told how to set it up; a debug build skips it with `MIDGARD_NO_PROMPT=1`, for runners). The idle lock: five minutes without input, by both the monotonic and the wall clock, and the app signs out of the gateway, stops the feeds and locks (`idle.rs`). "Reset this device" behind the Mac's confirmation on the sign-in screen: the core reloads the sample data, the host deletes its own files (never WebView2's profile) and the TPM key, and the app starts again at set-up. The audit: `tauri-webview-axe.sh` builds the app and `tools/axe-audit.mjs` runs axe-core in its WebView2 over the DevTools port, on 11 pages (set-up, sign-in, the personas, the six consoles, Heimdall's three views, Your Data), at 200% text with reduced motion, on a Windows runner in both pipelines. It found contrast and keyboard failures in the shared consoles, now fixed for every console (owner decision, 9 Dec 2026): the faint grey is #858c93 on ink and #646b72 on paper, the light accents (Forge, Mimir, Heimdall) take dark text, section numbers use the accent's text shade, the INTERNAL banner takes dark text, and the console shell makes any table or panel that scrolls keyboard-reachable and named (`ui/shared/src/scrollFocus.ts`). All 11 pages pass. In light mode, Forge's, Mimir's and Heimdall's accent text takes the darker shades the Apple apps already used on paper. The Apple apps' generated `Tokens.swift` and the map's faint colour follow the new greys; their text already met AA (faint text drawn in the muted grey, ink on fills chosen by contrast), so on the Mac and iPhone only decoration changes, with the next App Store build |
| W6 | MSIX for x64 and ARM64, the certification kit, and Store assets | Both packages pass the certification kit and the manual checks; the owner submits in Partner Center. *As built:* `packaging/package.sh` builds the UI, a release build for x64 and ARM64 (cross-built on either), and packs each as an MSIX (`AppxManifest.xml.in`: full trust, `internetClient`, Windows 10 1809 and later), then the `.msixbundle` Partner Center takes; the identity comes from Partner Center through `MIDGARD_MSIX_*`, else a marked test identity. Each package carries its tiles (`make-assets.py`, from the App Store icon) and `ThirdPartyNotices.txt` (`notices.py`: the crates compiled for that target, the UI's production packages, the fonts, with their licence texts). The `windows-client-package` job builds them by hand and on main. The dependency scan passes in full. The listing is `docs/store/microsoft-store-listing.md`. The certification kit (`appcert.exe`) is not installed on the build PC; Partner Center runs its own checks on submission |

Each phase is one or more PRs to `dev`, with the usual signed commits and checks.
Nothing before W6 changes the Store listing.

## 8. Risks

- **Supply chain:** Tauri's crate graph and the WebView2 bindings go through the same licence and advisory review as everything else. A crate that needs a newer Rust than 1.82 may force a hold-back, or a separate decision about the toolchain.
- **WebView2 differences:** the consoles are tested in Chromium. WebView2 is Chromium as well, but Heimdall's 3D view (WebGL) and the tile workers need a run on real hardware, on both architectures.
- **Store review:** the app must work on first launch without a server. It does, because of the sample workspace, but the review notes should say so, as they did for Apple.
- **Gate B:** the release gate for the shell audits stays closed until the `desktop-tauri` audit records a pass. Until then, each release candidate waives it as before.
