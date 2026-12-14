# Midgard Core: Microsoft Store listing

The Partner Center record for the Windows app, matching the App Store's **Midgard Core**
(`docs/store/app-store-listing.md`; owner decision, 9 Dec 2026). Paste each field below
into Partner Center. The text stays within Microsoft's limits.

## Product

| Field | Value |
|---|---|
| Product name (reserved) | Midgard Core |
| Package identity | from Partner Center, Product management > Product identity (reserved 11 Dec 2026), given to `package.sh` as below. None of it is secret: every published package carries it |
| `MIDGARD_MSIX_NAME` (`Package/Identity/Name`) | `VeldrisLtd.MidgardCore` |
| `MIDGARD_MSIX_PUBLISHER` (`Package/Identity/Publisher`) | `CN=18E568DE-8F38-45B7-A727-013949CB0DE7` |
| `MIDGARD_MSIX_PUBLISHER_DISPLAY` (`PublisherDisplayName`) | `Veldris Ltd.` |
| Package family name | `VeldrisLtd.MidgardCore_zh1kg42f0gq3y` |
| Store ID | `9P45KK8CBDCV` |
| Category | Business |
| Subcategory | (none) |
| Pricing | Free |
| Markets | All markets |
| Privacy policy URL | https://midgard.veldris.io/privacy |
| Website | https://midgard.veldris.io |
| Support contact info | https://midgard.veldris.io/support |
| Copyright and trademark info | 2026 Veldris Ltd |
| Additional licence terms | (none: the Microsoft Standard Application License Terms) |

## Packages

| Field | Value |
|---|---|
| Upload | `Midgard-<version>.msixbundle` (x64 and ARM64), from `clients/shells/desktop-tauri/packaging/package.sh` with the Partner Center identity set; each one uploaded is kept, with its SHA-256, on the `store-assets` branch (`windows/packages/<version>/`) |
| Device families | Windows 10/11 Desktop only |
| Minimum OS | Windows 10 version 1809 (10.0.17763.0), from the manifest |
| Restricted capability | `runFullTrust`, explained below |

**Why `runFullTrust`** (Submission options > Restricted capabilities):

> Midgard Core is a desktop app built with Tauri: a Win32 process hosting the system's WebView2. It needs full trust to keep its encryption keys in this PC's TPM (Platform Crypto Provider, through NCrypt), with DPAPI as the fallback, and to ask for Windows Hello before it opens them. It reads and writes only its own app data, and connects only to the servers and feeds the user adds, and to three map imagery hosts while a map is on screen.

## Age rating (IARC questionnaire)

Category "Productivity / business app". Answer "No" to every content question (violence, sex, language, drugs, gambling, user interaction and sharing, location sharing, purchases). Expected rating: everyone / 3+.

## Short description

Explore every console in the built-in sample workspace, then connect your own data server, import JSON or add live feeds. Your data stays on your PC, encrypted.

## Description (10,000)

Midgard Core brings the Midgard operations platform to Windows: one secure console for your organisation's data, operational picture, data pipelines, AI agents and software releases.

Open the app and start exploring straight away. The built-in sample workspace lets you try every console before you connect your own data.

SIX CONSOLES IN ONE APP

• Midgard: browse object types, search your data, follow links between objects with search-around, and review audit lineage, policies and markings.
• Admin: identity and access, dual-control approvals, keys, compute, observability, resilience and break-glass access.
• Heimdall: the operational picture, in a 2D view, a map and a 3D globe with satellite imagery. Track entities, see feed health, review alerts, and authorise actions through a human approval step.
• Forge: connectors, datasets, data-health expectations, schedules, a visual pipeline builder and a transform editor with a preview before every commit.
• Mimir: AI model plane, session traces, an agent studio with grounded answers and cited sources, a no-code logic builder, evaluation suites and guardrails that block prompt injection.
• Bifrost: release rings, artefacts, channels, fleet status and a rollback centre with health-gated promotion.

YOUR OWN DATA

• Connect your own Midgard data server over HTTPS. Midgard's screens then read your server, and the app shows who you're signed in as.
• Import an ontology and JSON Lines data files. Every line is checked first, and an import is all or nothing.
• Add live feeds of observations to Heimdall's picture. They're clearly marked as unverified and kept separate from signed tracks.

SECURITY AND PRIVACY BUILT IN

• Your keys are kept in this PC's TPM security chip where it has one, and Windows Hello (face, fingerprint or PIN) is asked before they open.
• The app locks itself after five minutes without use.
• Imported data is stored on your PC, encrypted.
• Security markings and clearances decide what each person can see.
• Actions that change state need a human approval step, and every action is recorded in an audit trail.
• No tracking, no analytics and no advertising. The app connects only to the servers and feeds you add, and to map imagery providers while a map is on screen.

MADE FOR WINDOWS

• Native packages for Windows on x64 and Arm PCs.
• Audited for WCAG 2.1 AA contrast and keyboard access, at 200% text, in every console.

Midgard Core is made by Veldris Ltd. For help, visit https://midgard.veldris.io/support.

## Product features (up to 20, 200 characters each)

1. Six consoles in one app: Midgard, Admin, Heimdall, Forge, Mimir and Bifrost
2. A built-in sample workspace to explore without an account
3. Connect your own Midgard data server over HTTPS
4. Import an ontology and JSON Lines data, checked line by line
5. Heimdall's operational picture in 2D, on a map and on a 3D globe
6. Live observation feeds, kept apart from signed tracks
7. Keys in the PC's TPM, opened with Windows Hello
8. Locks itself after five minutes without use
9. No tracking, analytics or advertising

## Search terms (7, up to 30 characters each)

operations console, ontology, data pipeline, audit trail, operational picture, AI agents, release management

## What's new in this version

First release for Windows.

## Notes for certification

> Midgard Core opens on "Set up this device", then a sign-in screen. Choose "Explore the sample workspace" and any person to sign in: no account or server is needed. Windows Hello (or the PC's PIN) is asked when signing in, to open the app's keys; a PC without Windows Hello set up is told how to set it up. Switch consoles with the bar at the top of the window. Heimdall's operating picture has 2D, Map and 3D views; Map and 3D load imagery from EOX, AWS Open Data and VersaTiles while on screen. Customers connect their own Midgard data server, import JSON files or add feeds from "Your data" in the top bar. The app doesn't collect any user data.

## Screenshots

Nine, 1920 × 1080, on the `store-assets` branch (`windows/screenshots/`), taken from the app on the
sample workspace (11 Dec 2026), in the order to upload: Heimdall's 3D globe, Midgard's
object types and search-around, Heimdall's operating picture, Forge's pipeline builder,
Mimir's agent studio, Bifrost's release rings, Your Data, and the sign-in screen.

## System requirements

Recommendations, from what the app uses (WebView2, a WebGL globe, Windows Hello); its
memory has not been measured.

| Field | Minimum | Recommended |
|---|---|---|
| Keyboard, mouse | yes | yes |
| Touch, camera, microphone, Bluetooth LE, NFC, telephony | no | no |
| Memory | 4 GB | 8 GB |
| DirectX | DirectX 11 | DirectX 12 |
| Video memory | 1 GB | 2 GB |
| Processor | x64 or ARM64, 2 cores | x64 or ARM64, 4 cores |
| Graphics | WebGL 2-capable GPU (any DirectX 11 GPU) | a dedicated or recent integrated GPU, for Heimdall's 3D globe |

## Store logos

Partner Center uses the package's own tiles (`clients/shells/desktop-tauri/packaging/Assets`,
made from the App Store icon by `make-assets.py`). Optional extra artwork: a 1:1 box art,
`windows/icons/BoxArt-1080x1080.png` on the `store-assets` branch, scaled from
`clients/shells/apple/Apps/Icon/AppIcon-1024.png` (there is no vector source).
