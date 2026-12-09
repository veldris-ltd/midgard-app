#!/usr/bin/env bash
# Build the Windows client's UI into clients/shells/desktop-tauri/ui/dist, which Tauri
# embeds (tauri.conf.json `frontendDist`): the app's own page at the root, and each of
# the six consoles beside it in <product>/, built for the app (`VITE_GATEWAY=core`: the
# core-backed gateway and the app bar, no demonstration banner). [FR-C-1] [RF-CL-5]
#
#   bash clients/shells/desktop-tauri/build-ui.sh        (after `pnpm install`)
#
# Each package is typechecked first, as its own `build` script does.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
dist="$here/ui/dist"
cd "$here/../../.."

rm -rf "$dist"
pnpm --filter @midgard/desktop-host typecheck
pnpm --filter @midgard/desktop-host exec vite build --outDir "$dist" --emptyOutDir --logLevel warn
for product in midgard heimdall forge mimir bifrost admin; do
    pnpm --filter "@midgard/console-$product" typecheck
    VITE_GATEWAY=core pnpm --filter "@midgard/console-$product" exec \
        vite build --outDir "$dist/$product" --emptyOutDir --logLevel warn
done
test -f "$dist/index.html"
for product in midgard heimdall forge mimir bifrost admin; do test -f "$dist/$product/index.html"; done
echo "build-ui: $dist holds the app page and six consoles"
