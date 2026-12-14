#!/usr/bin/env bash
# Build the Windows client's UI into clients/shells/desktop-tauri/ui/dist, which Tauri
# embeds (tauri.conf.json `frontendDist`): the app's own page at the root, and each of
# the six consoles beside it in <product>/, built for the app (`VITE_GATEWAY=core`: the
# core-backed gateway and the app bar, no demonstration banner). Heimdall is built with
# the public map tiles (`VITE_HEIMDALL_TILE_SOURCE=public`), as the Mac Maps edition
# fetches them; tauri.conf.json's CSP lets the window reach those three tile paths and no
# other origin. [FR-C-1] [FR-H-1] [RF-CL-5]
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
    tiles=none
    [ "$product" = heimdall ] && tiles=public
    VITE_GATEWAY=core VITE_HEIMDALL_TILE_SOURCE="$tiles" pnpm --filter "@midgard/console-$product" exec \
        vite build --outDir "$dist/$product" --emptyOutDir --logLevel warn
done
test -f "$dist/index.html"
for product in midgard heimdall forge mimir bifrost admin; do test -f "$dist/$product/index.html"; done
echo "build-ui: $dist holds the app page and six consoles"
