# Midgard client store assets

This branch holds only what the app stores take for the Midgard Core clients: the listing
text, icons, screenshots, and the packages submitted. The clients' source, and the tools
that build these packages, are on `dev`.

```
apple/
  listing.md            App Store Connect record for the iPhone and Mac apps
  icons/                the 1024 × 1024 app icons (iOS light, dark and tinted; macOS)
  screenshots/          to add: iPhone 6.9" (1320 × 2868) and Mac (2880 × 1800)
windows/
  listing.md            Partner Center record: identity, text, copyright, additional
                        license terms (a draft for legal review), system requirements
  icons/                AppTile-300x300.png (1:1 app tile icon), BoxArt-1080x1080.png
  poster/               9:16 poster art, 720 × 1080 and 1440 × 2160
  hero/                 16:9 super hero art, 1920 × 1080 and 3840 × 2160 (no text)
  trailer/              the trailer (MP4, 1920 × 1080) and its 1920 × 1080 thumbnail
  tiles/                the package's own tiles, as packed into the MSIX
  screenshots/          01–09, 1920 × 1080, in upload order
  packages/<version>/   the .msixbundle uploaded, and its SHA256SUMS
brand/
  veldris-mark.png      the Veldris corporate mark, 2000 × 2000, transparent
```

## Rules

- **Store assets only.** No source, build scripts or tooling on this branch.
- **No secrets.** No signing certificates, provisioning profiles, App Store Connect or
  Partner Center keys. The Windows bundle is unsigned: the Store signs what it publishes.
  The package identity in `windows/listing.md` is public; every published package carries it.
- **One folder per submitted version** under `packages/`, with its SHA-256, so what was
  uploaded can be matched to the file built.
- **Screenshots are taken from the app on the built-in sample workspace**, never from
  real data.

## Where each came from

| Asset | Source |
|---|---|
| Apple icons | `clients/shells/apple/Apps/Icon/` and the iOS app's `AppIcon.appiconset` on `dev` |
| Apple screenshots | the apps' `StoreScreenshotTests` UI tests, run on a Mac |
| Windows tiles | `clients/shells/desktop-tauri/packaging/Assets/` on `dev`, made by `make-assets.py` |
| Windows box art | `AppIcon-iOS-1024.png`, scaled to 1080 × 1080 (there is no vector source) |
| Windows app tile icon | `AppIcon-iOS-1024.png`, scaled to 300 × 300 |
| Poster, hero art, trailer | drawn by script from the design system's tokens and fonts (Oxanium, Space Grotesk, JetBrains Mono, all OFL), the app icon, the Veldris mark and the screenshots, 11 Dec 2026. The globe is generated, not a map |
| Trailer soundtrack | synthesised by the same script: no third-party music or samples |
| Veldris mark | supplied by the owner, 11 Dec 2026 |
| Windows screenshots | the app (WebView2) at 1920 × 1080 on the sample workspace, 11 Dec 2026 |
| `windows/packages/0.1.0` | `packaging/package.sh` with the Partner Center identity, from `dev` at `af8bdef3`, 11 Dec 2026 |
