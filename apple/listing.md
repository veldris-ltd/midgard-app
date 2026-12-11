# Midgard Core: App Store listing

One App Store Connect record for both apps: **Midgard Core**, bundle ID
`io.veldris.midgard`, SKU `midgard`, platforms iOS and macOS. Paste each field below into
App Store Connect. The character counts are within Apple's limits.

## App information

| Field | Value |
|---|---|
| Name (30) | Midgard Core |
| Subtitle (30) | Secure operations console |
| Primary category | Business |
| Secondary category | Productivity |
| Content rights | Contains third-party content: yes (map imagery and map data, credited in the app) |
| Age rating | 4+ (every question answered "None" or "No") |
| Copyright | 2026 Veldris Ltd |
| Support URL | https://midgard.veldris.io/support |
| Privacy policy URL | https://midgard.veldris.io/privacy |
| Marketing URL | (leave empty, or https://midgard.veldris.io) |
| Price | Free |

## Promotional text (170)

Explore every console in the built-in sample workspace, then connect your own data server, import JSON or add live feeds. Your data stays on your device, encrypted.

## Description (4000)

Midgard Core brings the Midgard operations platform to your Mac and iPhone: one secure console for your organisation's data, operational picture, data pipelines, AI agents and software releases.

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

• Imported data is stored on your device, encrypted.
• Security markings and clearances decide what each person can see.
• Actions that change state need a human approval step, and every action is recorded in an audit trail.
• No tracking, no analytics and no advertising. The app connects only to the servers and feeds you add, and to map imagery providers while a map is on screen.

MADE FOR MAC AND IPHONE

• Native on both, with keyboard shortcuts on the Mac (⌘1–⌘6 to switch consoles).
• Supports VoiceOver, Dynamic Type up to the largest accessibility sizes, Reduce Motion, and light and dark appearance.

Midgard Core is made by Veldris Ltd. For help, visit https://midgard.veldris.io/support.

## Keywords (100)

operations,console,ontology,data,pipeline,audit,map,globe,security,governance,release,AI agents

## App Review information

| Field | Value |
|---|---|
| Sign-in required | No |
| Contact | (the owner's name, phone and email in App Store Connect) |

Notes for the reviewer:

> Midgard Core opens on a built-in sample workspace, so no account or server is needed to review it. Choose a person on the first screen to sign in to the sample workspace. Switch consoles with the tab bar on iPhone, or ⌘1–⌘6 or the console bar on Mac. Heimdall's operating picture has 2D, Map and 3D views; Map and 3D load imagery from EOX, AWS Open Data and VersaTiles while on screen. Customers connect their own Midgard data server, import JSON files or add feeds from Your Data (the session menu on iPhone; Session > Your Data, ⇧⌘D, on Mac). The app doesn't collect any user data.

## App privacy ("nutrition label")

- **Data collection:** "No, we do not collect data from this app."
- **Tracking:** none.
- These answers match the privacy manifests (`PrivacyInfo.xcprivacy`) in both apps.

## Screenshots

| Platform | Size | Files |
|---|---|---|
| iPhone 6.9" | 1320 × 2868 | `01-heimdall-map` … `08-your-data` |
| Mac | 2880 × 1800 | to be taken once the test runner has Screen Recording permission |

## Export compliance (owner's decision)

Every build asks: "Does your app use encryption?" The app uses its own encryption: AES-256-GCM for imported data at rest, post-quantum key wrapping for the on-device key root, and HTTPS through Apple's system networking to the customer's server. The options:

1. **Exempt.** Choose this if the encryption only protects the user's own data and authenticates connections, which falls under the exemptions for data protection and authentication. App Store Connect then needs no documents.
2. **Standard encryption, not exempt.** This needs the yearly self-classification report to the US Bureau of Industry and Security. Distribution in France also needs a declaration.

This is a legal decision for Veldris. Once it's decided, set `ITSAppUsesNonExemptEncryption` in both Info.plists so the question isn't asked for every build.
