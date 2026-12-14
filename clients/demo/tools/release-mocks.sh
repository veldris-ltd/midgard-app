# Sourced by extract-fixtures.sh and extract-sample.sh: sets $root to a directory in
# which the demo tools read the signed release's mocks rather than the working tree's
# (owner decision 3 Dec 2026: the apps' fixtures, signed dataset and sample stay the
# release's while the web mocks move on, until the next release tag). [AC-C-13] [FR-C-5]
#
# The release tag is v<release>, or MIDGARD_SAMPLE_TAG. With it, $root is a scratch
# directory under $1 holding this tree's tools and inputs (committed or not) with the
# tag's sdk/ts/src and the tag's copy of the web screen Mimir's studio exchange was
# copied from (clients/demo/studio.json). A checkout without the tag (a shallow CI
# checkout, which fetches no tags) fetches that one tag from origin first, at depth 1;
# if it still is not here, $root is the tree with a warning, unless
# MIDGARD_REQUIRE_TAG=1 (CI), where it fails.
#
# Needs $release, and the repository root as the working directory.
release_mocks() {
    local scratch="$1" studio_src studio_tag p
    tag="${MIDGARD_SAMPLE_TAG:-v$release}"
    root="."
    if ! git rev-parse -q --verify "$tag^{commit}" >/dev/null && [ -z "${MIDGARD_SAMPLE_TAG:-}" ]; then
        GIT_TERMINAL_PROMPT=0 git fetch --quiet --depth=1 --no-tags origin "+refs/tags/$tag:refs/tags/$tag" 2>/dev/null ||
            echo "release-mocks: could not fetch $tag from origin" >&2
    fi
    if git rev-parse -q --verify "$tag^{commit}" >/dev/null; then
        studio_src="$(node -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).source.path)' clients/demo/studio.json)"
        root="$scratch/root"
        mkdir -p "$root"
        git archive HEAD -- Cargo.toml clients/demo sdk/ts/scripts | tar -x -C "$root"
        rm -rf "$root/sdk/ts/src"
        git archive "$tag" -- sdk/ts/src | tar -x -C "$root"
        # The Agent Studio screen is the release's, the one clients/demo/studio.json
        # pins by blob, even when MIDGARD_SAMPLE_TAG names another commit's mocks: the
        # screen moves on its own (an aria-label), and only the mocks are being compared.
        studio_tag="v$release"
        git rev-parse -q --verify "$studio_tag^{commit}" >/dev/null || studio_tag="$tag"
        git archive "$studio_tag" -- "$studio_src" | tar -x -C "$root"
        for p in Cargo.toml clients/demo/RELEASE clients/demo/tools clients/demo/personas.json clients/demo/overlay.json \
                clients/demo/studio.json sdk/ts/scripts; do
            cp -R "$p" "$(dirname "$root/$p")/"
        done
    elif [ "${MIDGARD_REQUIRE_TAG:-0}" = 1 ]; then
        echo "release-mocks: tag $tag not present and MIDGARD_REQUIRE_TAG=1: cannot read the release's mocks" >&2
        return 1
    else
        echo "release-mocks: warning: tag $tag not present; using the tree's mocks" >&2
    fi
}
