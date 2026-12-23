# Midgard's own Linux, for a user's computer

The Windows client sets a server up inside a WSL distribution of its own
(`docs/plans/2026-12-23-desktop-server-design.md`). This folder makes the image that
distribution is imported from: `midgard-host-wsl-x86_64.tar.gz` and
`midgard-host-wsl-aarch64.tar.gz`, two release artefacts gated and signed like every
other. [RC-33]

The Mac's image, a disk with its own kernel, is not made yet.

## What is in it

- Ubuntu's 24.04 base image, byte for byte as Canonical publishes it.
- Beside it, in `/var/cache/midgard-host`, the packages a Midgard server needs and the
  base lacks: systemd, Docker Engine with Compose, Python, nginx and what they depend on.
  They are the files Ubuntu and Docker published, **not yet installed**.
- A few files of ours: `/usr/lib/midgard/host-setup`, `/etc/wsl.conf` (Windows' drives are
  not mounted and Windows' programs cannot be started), and `/etc/midgard/hosted`, which
  tells `mg-install` where it is.

Installing packages means running their scripts as root on the right architecture. Doing
that in the release would need root and an emulator on the signing machine, and would not
give the same bytes twice. So the release only assembles files, and `host-setup` installs
them, offline, the first time the distribution starts.

## First start

1. The client verifies the image's signature, then imports it.
2. It runs `/usr/lib/midgard/host-setup` as root. That checks every package against the
   list in the image, installs them, enables Docker, and turns systemd on in
   `/etc/wsl.conf`. Run again after an interruption, it finishes; once done, it says so.
3. It restarts the distribution, which now starts with systemd, and runs `get.sh`.

`host-setup --status` answers `ready` or `not ready`.

## Files

| File | What |
|---|---|
| `host-image.lock` | Every package, by version and SHA-256, for both architectures |
| `lock.sh` | Writes the lock again at the newest versions (online, needs docker) |
| `host-image.sh` | `fetch` the pinned files, `check` them, `build` the image twice and compare |
| `licences.txt` | Each source package's licence, for the bill of materials |
| `files/` | What is added to the image |

## Taking updates

The release refuses an image that lacks a published security fix. When it does, or when
the weekly advisory refresh reports a `BLOCK` line under `midgard-host-wsl`:

```bash
bash deploy/host-image/lock.sh
just advisory-db-host-refresh
bash tools/ci/tests/host-image.test.sh
```

Review and commit the lock and `vendor/advisory-db-host` together. A new source package
also needs a line in `licences.txt`.

This is how the *image* is updated. A server already set up from it takes updates from
Ubuntu and Docker with apt, as any server does (the installer's `auto-updates` hardening).

## Advisories

Ubuntu's packages are matched against Canonical's own advisories, by source package.
Docker's are not in those, so they are matched as the Go modules they were built from
(the lock's `module` lines). That covers Docker's own code, not every library compiled
into its programs.

A finding with a published fix always blocks. One with no fix yet blocks when it is high,
critical or unscored, and otherwise is only reported.
`supply-chain/host-image/advisories.toml` holds accepted exceptions.

## Source code

Most of these packages are under the GPL or LGPL, which ask whoever distributes the
programs to offer their source. Midgard changes none of them. For every package the lock
names the exact source package and version, and Ubuntu's dated snapshot archive, which
its download addresses point to, keeps that source.

**Not settled:** whether pointing to Ubuntu's archive is enough, or Veldris must host the
source or make a written offer; and Canonical's terms for redistributing Ubuntu under its
name. Both are for the owner to decide before a release carries the image.
