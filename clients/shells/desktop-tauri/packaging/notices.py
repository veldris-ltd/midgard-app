#!/usr/bin/env python3
"""ThirdPartyNotices.txt for the Windows client's package: every third-party component
the app ships, its licence, its source, and the licence texts. [RF-CL-5] [FR-MS-6]

    python clients/shells/desktop-tauri/packaging/notices.py <rust-target> <out-file>

- Rust: the crates compiled into the executable for <rust-target> (normal dependencies
  only, from `cargo tree`: no build scripts, macros or other platforms' crates), with
  each crate's own licence files from the client's vendor/ (made by `cargo vendor`, as
  the dependency scan does). MPL-2.0 crates are named with a link to their source, as
  their exceptions in supply-chain/licences.toml require.
- JavaScript: the production packages of the app's page and the six consoles, found
  by following their `dependencies` through node_modules, with each package's licence
  file.
- Fonts: the three house fonts' OFL-1.1 licences.

A text identical to one already written is printed once and referred to.
"""
import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
DESKTOP = HERE.parent
ROOT = DESKTOP.parents[2]
VENDOR = DESKTOP / "vendor"
FONTS = ["Oxanium-OFL.txt", "SpaceGrotesk-OFL.txt", "JetBrainsMono-OFL.txt"]
LICENCE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE)", re.I)
WORKSPACE_PREFIXES = ("midgard", "mg-", "audit-", "pqc-")


def run(cmd: list[str], cwd: Path) -> str:
    # By full path: on Windows, pnpm is a .cmd shim the bare name does not find.
    exe = shutil.which(cmd[0]) or cmd[0]
    return subprocess.run([exe, *cmd[1:]], cwd=cwd, check=True, capture_output=True, text=True, encoding="utf-8").stdout


def rust_crates(target: str) -> list[tuple[str, str]]:
    out = run(
        ["bash", str(DESKTOP / "cargo.sh"), "tree", "--locked", "--target", target, "-e", "normal",
         "--prefix", "none"],
        ROOT,
    )
    crates = set()
    for line in out.splitlines():
        m = re.match(r"^(\S+) v(\S+)(?: \((.*)\))?", line.strip())
        if not m:
            continue
        name, version, where = m.groups()
        # This repository's own crates (reached by path) and proc-macros (run while
        # compiling, never shipped) are left out; "(*)" marks a crate already listed.
        if where and not where.startswith("registry") and "crates.io" not in where:
            continue
        crates.add((name, version))
    return sorted(crates)


def crate_licence(name: str, version: str) -> tuple[str, str, list[Path]]:
    d = VENDOR / f"{name}-{version}"
    toml = (d / "Cargo.toml").read_text(encoding="utf-8", errors="replace")
    lic = re.search(r'^license\s*=\s*"([^"]+)"', toml, re.M)
    repo = re.search(r'^repository\s*=\s*"([^"]+)"', toml, re.M)
    files = sorted(p for p in d.iterdir() if p.is_file() and LICENCE_FILE.match(p.name))
    return (
        lic.group(1) if lic else "see licence file",
        repo.group(1) if repo else f"https://crates.io/crates/{name}/{version}",
        files,
    )


def resolve(name: str, start: Path) -> Path | None:
    """Node's lookup: <dir>/node_modules/<name>, from `start` up to the repository."""
    d = start
    while True:
        cand = d / "node_modules" / name
        if (cand / "package.json").exists():
            return cand.resolve()
        if d == ROOT or d.parent == d:
            return None
        d = d.parent


def js_packages() -> list[dict]:
    """The production packages the app's page and the six consoles bundle: each UI
    package's `dependencies`, followed through node_modules (pnpm's links), the
    repository's own @midgard packages walked through but not listed."""
    roots = {
        "@midgard/desktop-host": DESKTOP / "ui",
        **{f"@midgard/console-{p}": ROOT / "products" / p / "ui" for p in ["admin", "bifrost", "forge", "heimdall", "midgard", "mimir"]},
    }
    seen: dict[tuple[str, str], dict] = {}
    visited: set[Path] = set()
    stack = [d.resolve() for d in roots.values()]
    while stack:
        d = stack.pop()
        if d in visited:
            continue
        visited.add(d)
        meta = json.loads((d / "package.json").read_text(encoding="utf-8"))
        name = meta.get("name", d.name)
        if not name.startswith("@midgard/"):
            lic = meta.get("license")
            if isinstance(lic, dict):
                lic = lic.get("type")
            repo = meta.get("repository")
            if isinstance(repo, dict):
                repo = repo.get("url")
            seen[(name, meta.get("version", "?"))] = {
                "licence": lic or "see licence file",
                "homepage": meta.get("homepage") or repo or f"https://www.npmjs.com/package/{name}",
                "path": d,
            }
        for dep in {**meta.get("dependencies", {}), **meta.get("optionalDependencies", {})}:
            found = resolve(dep, d)
            if found:
                stack.append(found)
    return [dict(name=n, version=v, **m) for (n, v), m in sorted(seen.items())]


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    target, out = sys.argv[1], Path(sys.argv[2])
    if not VENDOR.is_dir():
        print(f"notices: {VENDOR} is missing: run cargo.sh vendor first", file=sys.stderr)
        return 1
    texts: dict[str, int] = {}
    body: list[str] = []

    def text_block(label: str, raw: str) -> str:
        digest = hashlib.sha256(raw.strip().encode()).hexdigest()
        if digest in texts:
            return f"    (licence text: as text {texts[digest]} above)\n"
        texts[digest] = len(texts) + 1
        return f"    --- text {texts[digest]}: {label} ---\n" + "\n".join("    " + l for l in raw.strip().splitlines()) + "\n"

    body.append("Midgard Core for Windows: third-party notices\n")
    body.append("Midgard Core is Copyright 2026 Veldris Ltd, licensed under the Apache License 2.0.")
    body.append("It includes the components below, each under its own licence. Components under the")
    body.append("Mozilla Public License 2.0 are used unmodified; their source is at the address given.\n")

    crates = rust_crates(target)
    body.append(f"=== Rust crates ({len(crates)}) ===\n")
    for name, version in crates:
        licence, repo, files = crate_licence(name, version)
        body.append(f"{name} {version}\n    Licence: {licence}\n    Source: {repo}")
        for f in files:
            body.append(text_block(f"{name} {f.name}", f.read_text(encoding="utf-8", errors="replace")))
        if not files:
            body.append("    (no licence file in the crate; its licence is named above)\n")

    packages = js_packages()
    body.append(f"=== JavaScript packages ({len(packages)}) ===\n")
    for p in packages:
        body.append(f"{p['name']} {p['version']}\n    Licence: {p['licence']}\n    Source: {p['homepage']}")
        files = sorted(f for f in p["path"].iterdir() if f.is_file() and LICENCE_FILE.match(f.name)) if p["path"].is_dir() else []
        for f in files:
            body.append(text_block(f"{p['name']} {f.name}", f.read_text(encoding="utf-8", errors="replace")))
        if not files:
            body.append("    (no licence file in the package; its licence is named above)\n")

    body.append("=== Fonts ===\n")
    for f in FONTS:
        body.append(f"{f.replace('-OFL.txt', '')}\n    Licence: OFL-1.1")
        body.append(text_block(f, (ROOT / "ui/design-system/src/fonts" / f).read_text(encoding="utf-8")))

    out.write_text("\n".join(body), encoding="utf-8", newline="\r\n")
    print(f"notices: {len(crates)} crates, {len(packages)} packages, {len(FONTS)} fonts, {len(texts)} distinct texts -> {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
