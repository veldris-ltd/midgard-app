#!/usr/bin/env bash
# Build the Windows client's Microsoft Store packages: an MSIX for x64 and for ARM64, and
# the .msixbundle of both that Partner Center takes. [RF-CL-5]
#
#   bash clients/shells/desktop-tauri/packaging/package.sh [x64|arm64 ...]
#
# Out: clients/shells/desktop-tauri/target/msix/ (Midgard-<version>-<arch>.msix, and
# Midgard-<version>.msixbundle when both were built).
#
# The package identity is the one Partner Center reserved for the app (Product
# management > Product identity), from the environment:
#   MIDGARD_MSIX_NAME               Package/Identity/Name
#   MIDGARD_MSIX_PUBLISHER          Package/Identity/Publisher (CN=...)
#   MIDGARD_MSIX_PUBLISHER_DISPLAY  Package/Properties/PublisherDisplayName
# Without them the package carries a test identity, says so, and is for local
# installation only. The Store signs what it publishes; for a local install, set
# MIDGARD_MSIX_PFX (and MIDGARD_MSIX_PFX_PASSWORD) to a certificate whose subject is the
# publisher, and the packages are signed with it.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
desktop="$(cd "$here/.." && pwd)"
root="$(cd "$desktop/../../.." && pwd)"
out="$desktop/target/msix"
archs=("$@")
[ "${#archs[@]}" -gt 0 ] || archs=(x64 arm64)

case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) ;;
    *) echo "package: the Windows client is packaged on Windows only" >&2; exit 1 ;;
esac

# The Windows SDK's packaging tools, for this machine's architecture.
sdk_bin() {
    local host kits latest
    case "${PROCESSOR_ARCHITECTURE:-AMD64}" in ARM64) host=arm64 ;; *) host=x64 ;; esac
    kits="${WindowsSdkDir:-/c/Program Files (x86)/Windows Kits/10}/bin"
    latest="$(ls -d "$kits"/10.* 2>/dev/null | sort -V | tail -1)"
    [ -n "$latest" ] && [ -x "$latest/$host/makeappx.exe" ] || {
        echo "package: makeappx.exe is missing: install the Windows 10/11 SDK" >&2
        exit 1
    }
    echo "$latest/$host"
}
bin="$(sdk_bin)"

name="${MIDGARD_MSIX_NAME:-VeldrisLtd.MidgardCore.Test}"
publisher="${MIDGARD_MSIX_PUBLISHER:-CN=Veldris Ltd (test)}"
publisher_display="${MIDGARD_MSIX_PUBLISHER_DISPLAY:-Veldris Ltd}"
if [ -z "${MIDGARD_MSIX_NAME:-}" ] || [ -z "${MIDGARD_MSIX_PUBLISHER:-}" ]; then
    echo "package: NOTE: no Partner Center identity set (MIDGARD_MSIX_NAME, MIDGARD_MSIX_PUBLISHER):" >&2
    echo "package: these packages carry a test identity and are for local installation only" >&2
fi
# The app's version (tauri.conf.json), as the four parts MSIX needs, the last 0.
version="$(sed -n 's/^ *"version": *"\([0-9.]*\)".*/\1/p' "$desktop/src-tauri/tauri.conf.json" | head -1)"
case "$version" in *.*.*) ;; *) echo "package: no version in tauri.conf.json" >&2; exit 1 ;; esac
msix_version="$version.0"

# The tiles are committed; where Pillow is installed, check they still match the icon.
if python -c "import PIL" 2>/dev/null; then
    python "$here/make-assets.py" --check
else
    echo "package: Pillow is not installed: the committed tiles are used unchecked" >&2
fi
bash "$desktop/build-ui.sh" >&2
[ -d "$desktop/vendor" ] ||
    bash "$desktop/cargo.sh" vendor --locked --versioned-dirs "$desktop/vendor" > /dev/null

mkdir -p "$out"
built=()
for arch in "${archs[@]}"; do
    case "$arch" in
        x64) triple=x86_64-pc-windows-msvc ;;
        arm64) triple=aarch64-pc-windows-msvc ;;
        *) echo "package: no architecture $arch (x64 or arm64)" >&2; exit 2 ;;
    esac
    echo "package: $arch: building ($triple)" >&2
    bash "$desktop/cargo.sh" build --release --locked --target "$triple" >&2
    layout="$out/layout-$arch"
    rm -rf "$layout"
    mkdir -p "$layout/Assets"
    cp "$desktop/target/$triple/release/midgard.exe" "$layout/"
    cp "$here"/Assets/*.png "$layout/Assets/"
    sed -e "s|@NAME@|$name|" -e "s|@PUBLISHER@|$publisher|" -e "s|@PUBLISHER_DISPLAY@|$publisher_display|" \
        -e "s|@VERSION@|$msix_version|" -e "s|@ARCH@|$arch|" \
        "$here/AppxManifest.xml.in" > "$layout/AppxManifest.xml"
    python "$here/notices.py" "$triple" "$layout/ThirdPartyNotices.txt" >&2
    msix="$out/Midgard-$version-$arch.msix"
    "$bin/makeappx.exe" pack -o -h SHA256 -d "$(cygpath -w "$layout")" -p "$(cygpath -w "$msix")" >&2
    built+=("$msix")
done

if [ "${#built[@]}" -eq 2 ]; then
    bundle_dir="$out/bundle"
    rm -rf "$bundle_dir"
    mkdir -p "$bundle_dir"
    cp "${built[@]}" "$bundle_dir/"
    bundle="$out/Midgard-$version.msixbundle"
    "$bin/makeappx.exe" bundle -o -bv "$msix_version" -d "$(cygpath -w "$bundle_dir")" -p "$(cygpath -w "$bundle")" >&2
    built+=("$bundle")
fi

if [ -n "${MIDGARD_MSIX_PFX:-}" ]; then
    for f in "${built[@]}"; do
        "$bin/signtool.exe" sign -fd SHA256 -f "$(cygpath -w "$MIDGARD_MSIX_PFX")" \
            ${MIDGARD_MSIX_PFX_PASSWORD:+-p "$MIDGARD_MSIX_PFX_PASSWORD"} "$(cygpath -w "$f")" >&2
    done
fi
for f in "${built[@]}"; do
    echo "package: $(cygpath -w "$f") ($(wc -c < "$f") bytes)"
done
