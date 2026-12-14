# Midgard server installer: design

**Status:** proposed 9 December 2026; I1 to I6 built (each phase's "as built" note below). Builds on the existing installer,
`deploy/installer/mg-install` ([README](../../deploy/installer/README.md)). [RC-33]
[NFR-SEC-1] [NFR-AVA-1]

## Goal

Install Midgard on a Linux server, clean and hardened, from a download that takes a
minute to start:

- one command from the repository starts it, and it installs the signed release, not a
  build on the server;
- a browser wizard in the Midgard design system walks through every option, and the same
  steps run as a full-screen terminal UI and from an answers file;
- it shows the host in detail, checks it for problems and signs of compromise, and
  hardens it, each change shown before it is made, or only reports;
- it finds an existing install and offers to check, repair or upgrade it;
- every run is recorded, and its log and audit are readable in the wizard.

## Owner decisions (9 Dec 2026)

| Question | Decision |
|---|---|
| GUI | A browser wizard served on the server's loopback address, reached through an SSH tunnel with a one-time link; the same steps as a full-screen terminal UI and from an answers file, from one engine |
| Source | The signed release by default: download, verify every signature with `mg-verify` against the release trust anchor, assemble images locally. Building from a source checkout stays an option |
| Host | All of: OS updates and hardening; SSH and firewall; automatic updates and intrusion protection; kernel, audit and time; a report-only mode. Also: detect an existing install and offer upgrades; check the host's hardware and software for threats, compromise and problems; show detailed host information; show the audit and logs of installs |
| Access | Loopback and an SSH tunnel by default, as today; publishing on a domain over HTTPS (Let's Encrypt or the owner's certificate) as an option |

## What stays

The existing installer is the base, not something replaced. Its sizing tiers, the four
sector profiles and their guidance, the product, model, data and feed choices, the first
users with a second factor, dual-control administrators, the egress firewall rule,
loopback-only ports, Docker's key check, the install-folder checks, resumable steps, the
self-check at the end, `status`, `backup`, `add-user` and `uninstall` all carry over, with
their tests.

## 1. One engine, three faces

The install is a list of **steps**. Each step has an id, a title, what it will change
(shown before anything runs), a check (is it already done?) and an action. A run is a
plan of steps from the choices, then the actions, each emitting progress events as JSON
lines. All three faces drive the same engine:

- **Browser wizard.** `mg-install` starts a small local server, bound to `127.0.0.1` on a
  random port, and prints a one-time link (a 256-bit token in the fragment) and the SSH
  tunnel command. The server answers only that token, for this run, and stops when the
  install ends or after 30 minutes idle. Its pages are a static app in the design system
  (`ui/installer`, shipped in the release as `midgard-installer.ui.tar`), so they look
  like the consoles. They read the plan and stream the progress.
- **Terminal UI.** Full screen, keyboard-driven, the same screens as the wizard, for a
  plain SSH session or a console with no browser.
- **Answers file.** As today: `KEY=VALUE`, never executed, nothing changes without
  `CONFIRM=yes`.

The engine stays in Bash and Python 3.8+ (both already required), so nothing new is
installed on the server to run it. The wizard's server uses Python's standard library
only.

## 2. Getting it

`deploy/installer/get.sh` is the one command, and a release asset:

```bash
curl -fsSLO https://github.com/veldris-ltd/midgard-app/releases/download/<tag>/get.sh
sudo bash get.sh
```

The trust chain: `get.sh` is fetched over HTTPS from the repository's releases. It holds
the tag and the SHA-256 of that release's `mg-verify` for each architecture, written
into it by the release pipeline. It downloads `mg-verify`, checks that hash, then uses
`mg-verify` and the release trust anchor (`deploy/trust/release-trust.pub`, ML-DSA-87)
to verify every other artefact before it is used: the installer, the service binaries,
the console and installer UIs, and `images.lock`. Images are assembled from the verified
binaries (`deploy/images/build.sh --verified`), so the server compiles nothing. Nothing
unverified is run.

**Architectures.** rc.4's release binaries are aarch64 only (the signing runner's). Most
rented servers are x86_64, so the release pipeline must build, scan and sign both Linux
architectures (phase I2; owner decision, 9 Dec 2026: multi-architecture releases). Until
it does, an x86_64 server uses the source build, and the installer says why.

How architecture becomes part of a release:

- **Cross-compiled on the one signing runner.** The workspace compiles no C code, so the
  toolchain image only adds both Linux Rust targets and a linker for the other machine's
  architecture. `mg-repro --target` builds each target twice and proves it reproducible,
  as for the native one, and its report names the target.
- **The architecture is in the artefact's id.** The Bifrost registry keys an artefact by
  id and version and refuses a second digest for the same pair, so each binary is gated
  and admitted once per architecture, as `<bin>-linux-<arch>` (`mg-verify-linux-x86_64`,
  `mg-verify-linux-aarch64`). The registry's format and its signed bytes do not change,
  and "the admitted set equals the gated set" compares the same ids.
- **The target is named twice:** in the artefact's id, and in its repro report
  (`"target": "x86_64-unknown-linux-gnu"`), which is admitted to the registry and
  published with the binary. The signed attestation's format does not change.
- **Images are multi-architecture indexes**: one `images.lock` line and one digest per
  image, holding both architectures, so the chart and the air-gap bundle keep one entry
  per image.

Sub-phases, each its own PR: **I2a** the toolchain image, `mg-repro --target`, both
architectures through the gate, the registry and publishing; **I2b** multi-architecture
images and the air-gap bundle; **I2c** `get.sh` and installing from the verified release.
An rc.5 release on the signing runner proves the three together.

*I2b as built:* `service.Dockerfile`'s prep stage runs on the build machine's platform
and takes each architecture's binaries by `TARGETARCH`; the runtime stage has no `RUN`,
so one `buildx --platform linux/amd64,linux/arm64` build makes both with no emulation,
twice, to the same index digest (BuildKit's own provenance and SBOM attestations off:
they record the build's time). Each binary starts through the entrypoint on the host's
architecture always, on the other where the machine emulates it; `release-images`
requires both, so the signing runner needs QEMU's binfmt handlers, which the preflight
checks (docs/ops/PKI.md, "Signing runner", 1). The air-gap bundle and its install
already handle image indexes, as the external images are ones. Checked on an aarch64
host: `http-gateway` built for both architectures, reproducible, and started on
aarch64.

*I2c plan.* The single-server install runs on compose, from one image holding every
service's binary and two helper scripts, which today is compiled on the server. From a
release, that image is assembled from the release's verified binaries instead. The
release therefore publishes, gated and signed like every other artefact:

- **`midgard-installer-kit`**, a reproducible archive of `deploy/installer`,
  `deploy/compose`, `deploy/trust` and `samples`: what `mg-install` reads, without
  the source it compiles;
- **`get.sh`**, written by the release with its tag, the SHA-256 of each
  architecture's `mg-verify` and the release trust anchor.

The console needs nothing new: the release's `midgard-console-midgard` bundle is already
the build the installer serves, an HTTP-gateway console calling the gateway on the
server's loopback (`VITE_GATEWAY` unset means `http`, and that address is its default).

`get.sh` checks the downloaded `mg-verify` against its hash, then verifies the kit with
it and runs the kit's `mg-install --release DIR`. In that mode the installer downloads
this architecture's binaries and the console bundle (`midgard-console-midgard`) into DIR, verifies every one with
`mg-verify` against the anchor (refusing the install at the first failure), builds the
compose image from them (`deploy/compose/release.Dockerfile`, no compiler) and the
console image from the bundle, and carries on with the same steps as today. Nothing it
runs was compiled on the server or left unverified. `--release DIR` also takes a
directory filled by hand, for a server that cannot reach GitHub.

The source build stays (`sudo deploy/installer/mg-install --from-source`), for
development and for a checkout that is ahead of the latest release.

## 3. The host

### Information

Shown first, and kept in the report: hardware (processor, cores, memory and whether it
is ECC, disks with their size, health and RAID, GPU, TPM), firmware and Secure Boot,
virtualisation, the OS and its support end date, kernel, time sync, network interfaces
and listening ports, users who can use `sudo`, the SSH server's settings, the security
modules (AppArmor or SELinux) and their mode, Docker's version and settings, and pending
updates.

### Checks

Each check is **pass**, **warn** or **fail**, says why, and says what to do. They only
read. Among them:

- **Problems:** an unsupported or end-of-life OS, too little memory or disk, a failing
  disk (SMART), memory errors (EDAC), a tainted kernel, clock drift, pending security
  updates, Docker listening on a network port, ports Midgard needs already in use.
- **Signs of compromise:** system packages whose files no longer match their checksums
  (`debsums` or `rpm -Va`), set-user-ID programs no package owns, processes running from
  deleted files or `/tmp`, unexpected listening services, unknown kernel modules, cron
  entries and `authorized_keys` entries changed recently, repeated failed sign-ins, and
  a sustained processor load from an unknown process. These are indicators, not proof:
  the installer says so, and a failed indicator stops the install until the owner
  confirms they have looked.
- **Hardening baseline:** each hardening module below, checked without changing it.

**Report only** runs the information and the checks, writes the report, and changes
nothing: `sudo mg-install check --report`, or the first choice in the wizard.

### Hardening

Each module shows exactly what it will change (files and settings, before and after),
can be switched off, and records what it changed so `mg-install harden --undo` puts it
back:

| Module | What it does |
|---|---|
| **OS updates** | applies pending updates (a reboot is offered, never forced) |
| **SSH** | keys only, no root and no password sign-in, modern ciphers only. Applied only after the installer confirms the person running it has a working key, and with a safety net: the change reverts by itself unless confirmed from a **new** SSH session within five minutes |
| **Firewall** | nftables, default-deny inbound, SSH allowed (and 443 if Midgard is published), with the same revert-unless-confirmed net. Docker's own rules are kept |
| **Automatic updates** | security updates installed daily (`unattended-upgrades` or `dnf-automatic`), with an optional reboot window |
| **Intrusion protection** | `sshguard` (or `fail2ban` where it is the distribution's choice) against password guessing |
| **Kernel and network** | a sysctl baseline (CIS-style: no source routing or redirects, SYN cookies, restricted kernel pointers and `dmesg`, protected links) |
| **Audit** | `auditd` rules for Midgard's folders and keys, Docker, sudo and SSH |
| **Time** | `chrony`, checked to be in sync |

## 4. An existing install

The installer finds an install from its `install.env` (and Docker's `midgard` project if
the file is gone), reads its version and choices, checks its health, and offers:

- **Check and repair**, with the same choices (as today);
- **Upgrade** to the release being installed: a backup first (required, verified), the
  steps in [UPGRADING.md](../ops/UPGRADING.md) for the versions in between (the mesh
  certificate reissue, token changes and so on), then the self-check; if the self-check
  fails, it offers to restore the backup;
- **Change the choices** (products, feeds, access);
- **Remove**, keeping the data or not (as today).

## 5. Publishing over HTTPS (optional)

A domain name, then either a Let's Encrypt certificate (HTTP-01 on port 80, opened only
while it is issued and renewed) or the owner's certificate and key. A reverse proxy on
the host (nginx, with the console's security headers, HSTS and TLS 1.2+) serves the
console and the gateway on 443; the firewall opens 443 only. The gateway's allowed
origins gain the domain. Loopback stays as it is.

## 6. Audit and logs

Every run appends a record to `/opt/midgard/history/`: when, who (the `sudo` user), the
choices, the plan, each step's result, and every host change the hardening made. Each
record carries the SHA-256 of the one before, so a removed or altered record shows. The
wizard shows the history, the current run's log, each service's log, and the result of
verifying Midgard's signed audit ledgers. No record holds a secret.

## 7. Phases

| Phase | What | Done when |
|---|---|---|
| I1 | The step engine and its JSON events under today's installer; host information and checks; the report-only mode | `mg-install check --report` writes the full report on the supported distributions; today's install still passes its tests. *As built:* `deploy/installer/hostcheck.py` (standard library, every read through one `Host` object) gathers the details and runs 27 checks in the three groups; `mg-install check` shows the quick ones, `check --report [DIR]` all of them and writes the report (Markdown and JSON, mode 0600); the server screen runs them and a failed check needs `HOST_CHECKS_REVIEWED`; `run()` and `step()` write JSON events to `MG_EVENTS`. Tested by 24 unit tests on fake hosts and by the installer's test, and run on Ubuntu 24.04 (WSL, aarch64) as a user and as root, which found and fixed two false alarms (container image layers and merged `/usr` in the set-user-ID check). The other distributions are tested with the VM matrix (section 8) |
| I2 | The release path: both Linux architectures built, scanned and signed by the release pipeline; `get.sh`; install from the verified release | A fresh x86_64 and aarch64 server installs a tagged release with nothing compiled |
| I3 | The browser wizard (`ui/installer`, the local server, the one-time link) and the full-screen terminal UI | Both run every screen of today's installer and the report |
| I4 | Host hardening modules, with the revert-unless-confirmed net and `harden --undo` | Each module applies and undoes on each supported distribution, and an SSH change that would lock the owner out reverts |
| I5 | Existing installs: detection, upgrade with backup and restore, history and the log and audit views | rc.4 upgrades to the next release in place, and a failed upgrade restores |
| I6 | Publishing over HTTPS | A domain serves the console with a valid certificate, and only 443 and SSH are open |

Each phase is one or more PRs to `dev`, with the usual signed commits and checks.

*I3 plan.* The engine already has the seam the faces need: an answers file drives the
whole install, and `MG_EVENTS` streams each step. So the faces gather answers and the
engine installs; neither face reimplements a step.

- `mg-install describe` prints, as JSON, everything the screens show: the server's facts
  and the verdict of each server check (the same `ok`/`warn`/`bad` lines, captured as
  events), the quick host checks (`hostcheck.py`'s report), an existing install, the
  profiles with their recommendations and guidance, the products, the feed families with
  how many feeds each has, and the answer keys.
- `deploy/installer/engine.py` (standard library), shared by both faces: reads the
  description, checks a set of answers against it, writes the answers and the first
  user's password to files only root can read in a private folder, runs
  `mg-install --answers` with `MG_EVENTS`, and follows its events. The authenticator key
  is picked out of the engine's output in memory, offered once, and never written down.
- `mg-install wizard`: `wizard.py` serves on `127.0.0.1` on a random port, prints the
  one-time link (a 256-bit token in the fragment, so it never reaches a log) and the SSH
  tunnel command. Every API call carries the token; the server also refuses a `Host`
  that is not its own loopback address (DNS rebinding) and a cross-origin write. It runs
  one install and stops 30 minutes after the last request. The pages, in
  `deploy/installer/wizard/`, are static HTML, CSS and JavaScript with no build step,
  styled by the design system's own tokens and fonts (`ui/design-system/src/tokens` and
  `fonts`, added to the installer kit), under a CSP that allows nothing but this origin.
  That replaces the separate `midgard-installer.ui.tar` artefact: the pages work from a
  checkout and from the kit alike, with no Node on the server.
- `mg-install tui`: `tui.py`, the same screens full screen with `curses`.
- `mg-install` in a terminal asks which face to use; the line-by-line screens stay as the
  third.

*I3 as built.* As planned above. `describe` takes 2.5 s on Ubuntu 24.04 (WSL, aarch64),
with seven server checks and 26 host checks. `deploy/installer/test_wizard.py` (21 tests,
run by the installer's test) covers:

- every validation rule;
- the run's private files and their removal;
- the authenticator key taken out of the output and offered once;
- the server's token, loopback-`Host`, JSON-only and same-origin guards, paths outside
  the pages refused, one install per wizard, and the idle stop;
- the pages holding no inline script, style or HTML sink;
- the terminal UI driven by keystrokes in a pseudo-terminal from Welcome to Installed.

The wizard was walked screen by screen in a browser against the real `describe`, up to
the server refusing an invalid Install. A real install from either face waits for the
VM matrix (section 8): neither was run on the signing runner.

*I4 as built.* `deploy/installer/harden.py` (standard library) holds the eight modules
of section 3, each with a plan that only reads and an apply that records every change
in a root-only journal (`/var/lib/midgard/harden/`): a file's earlier content, the
folders it made, the packages added (purged again on Debian), each service's state and
each kernel setting's value. Every read, write and command goes through one `Host`. The
sysctl baseline is `hostcheck.py`'s own, so the check and the module cannot drift.

- **The net.** The revert is scheduled first (a `systemd-run` timer, else a detached
  sleep), then SSH or the firewall changes. `harden --confirm` cancels it, but only from
  a different login session: the audit session id, which `sudo` keeps, else the sshd
  above the process. A session that cannot be told apart gets no SSH or firewall change
  at all, rather than one that cannot be confirmed.
- **The faces.** `describe` carries each module's plan; the wizard and the terminal UI
  have a Hardening screen with every ready module on and each change shown before and
  after. `HARDEN` and `HARDEN_REBOOT_TIME` are answer keys; the install applies them
  last, once every check has passed, and a module that cannot be applied only warns. A
  pending SSH or firewall change is a `harden-pending` event, which both faces show with
  the confirm command. `mg-install harden` plans, applies, undoes, confirms and reports
  on its own.
- **Tested.**
  - `test_harden.py` (27 tests): every module against a fake server, for both families,
    including that no plan runs anything that changes the system.
  - In throwaway containers of Ubuntu 24.04, Debian 12 and Rocky Linux 9: every module
    but updates applied and undone. The real `sshd -t` and `nft -c` accepted the
    settings, and `sshd -T` showed them in force. Confirming from the same session was
    refused, and from another was kept. The package set came back exactly.
  - What stays after undo is the distributions' own: system accounts a package created,
    and on Rocky audit's default rules and an empty folder that `dnf remove` leaves.
  - The containers found two faults, both fixed: Debian 12's `nft` could not name the
    ICMP protocols without `/etc/protocols` (the rules now use their numbers), and
    `apt-get remove` left the packages' configuration behind (undo now purges).
  - Not yet run on a booted VM, with systemd running the services and the timer, and a
    real second SSH sign-in: that is section 8's matrix.

*I5 as built.*

- **Finding an install.** `install.env`, or Midgard's Docker volumes without one, which
  both faces report as such. A complete install from another release or commit is
  upgraded; the same one is repaired; one that never finished resumes.
- **The upgrade** (`upgrade_now`). A backup of every volume, checked (each archive
  against `SHA256SUMS`, and each read back whole) before anything else. The running
  release's images, tagged `:rollback`, and its files (`src.rollback`, `site.rollback`)
  are kept. The install's own steps then run in a subshell, which carry out
  `UPGRADING.md` through compose's `init`, and all its checks. If any step fails,
  `restore_from` (offered; `RESTORE_ON_FAILURE`, yes by default, in an answers file)
  puts back the volumes, images, files and choices, starts them, and checks the
  gateway. `mg-install restore DIR` does the same for any backup; a backup taken
  outside an upgrade puts back the volumes only.
- **History.** `history.py`: each run's record goes to `INSTALL_DIR/history` when it
  ends, ok or failed, from the run's own events (collected whether or not `MG_EVENTS`
  is set). Each record chains to the SHA-256 of the one before. Each record's hash goes
  to the system journal under the history's random chain id, so a change to the newest
  record shows too, and a purged install's journal lines are not mistaken for this
  one's. `mg-install history` lists and checks it.
- **The faces.** On finding an install, both faces offer the upgrade, show each
  service's state, and show the history and whether it holds. The wizard opens each
  service's log; only services of the install found can be named. The audit view
  reports the services' health, because each service verifies its signed ledger at
  start and refuses to start otherwise; there is no separate verify command to run.
- **Tested.**
  - `test_history.py` (9 tests): chain, alteration, removal, the journal anchor, and
    another chain's lines.
  - `mg-install.test.sh`: the upgrade decision, the backup check (a changed archive,
    a truncated one and a missing `SHA256SUMS` are refused), and a run's record.
  - The wizard's tests (23), including the log endpoint.
  - Against real Docker volumes and image tags (throwaway `mgtest-*` names, removed
    after): back up, keep, change everything, restore, and every volume, the image
    tag, the source, the site and the choices come back exactly; a damaged backup is
    refused.
  - The Welcome screen was checked in a browser against a stand-in rc.4 install.
  - Not yet run: an rc.4 install upgraded in place to rc.5 on a VM, and one forced to
    fail and restored. That needs rc.5, and section 8's matrix.

*I6 as built.* Section 5, with one change: the gateway's allowed origins are not
widened. The console and the gateway share one origin instead, so the browser sends
nothing cross-origin.

- **`deploy/installer/publish.py`** (standard library) is built on harden.py's `Host`,
  journal and undo, with its own journal in `/var/lib/midgard/publish/`. `plan` changes
  nothing. `apply` makes these changes, each recorded:
  - adds nginx, and certbot for Let's Encrypt (EPEL first, on its own, on Red Hat);
  - turns off Debian's welcome site;
  - copies an owner's certificate after checking it names the domain, matches its key
    and has more than 14 days left;
  - writes `/etc/midgard/publish.json`;
  - opens 443 in Midgard's firewall, keeping every port it already allowed;
  - for Let's Encrypt, writes the port-80 site first, then issues with certbot's webroot
    method. certbot's hooks open port 80 in the firewall's `acme` set and close it again,
    and reload nginx on renewal;
  - writes the full site and checks it with `nginx -t`.

  A failure puts back everything at once. `undo` puts back everything, newest first.
  It refuses on Plesk, and when another program holds 80 or 443. The domain is checked
  against a strict name pattern before it reaches nginx or certbot.
- **The site.** TLS 1.2 and 1.3, AEAD forward-secret ciphers, no session tickets, HSTS
  (two years, without `includeSubDomains`, so the owner's other names are untouched),
  `server_tokens off` and a 1 MiB body limit. `X-Forwarded-For` is set to
  `$remote_addr`, replacing what the client sent. `/` goes to the console's port and
  `/api/v1/` to the gateway's.
- **The gateway** gets `--trusted-proxy` with the `midgard_edge` network's gateway
  address. Measured in a container: a host process connecting to a `127.0.0.1`-published
  port on a bridge with no masquerade arrives from that address, through Docker's proxy.
  `write_site` adds the flag while `publish.json` exists, and `publish`/`unpublish`
  recreate the gateway.
  - Residual: any local process reaching the loopback port arrives from the same address,
    so it could name another address in `X-Forwarded-For` and spread its sign-in
    attempts. That needs a foothold on the server, and the limit is a brake on guessing,
    not the control.
- **The console.** `gatewayBaseUrl` (SDK) resolves the console's gateway URL. A console
  built for the loopback edge, served over `https://`, uses its own origin with the same
  path, so the release's console works published with no rebuild. The CSP's
  `connect-src 'self'` already allows it. Any other built URL stands.
- **The engine.** Answer keys `PUBLISH_DOMAIN`, `PUBLISH_CERTIFICATE`,
  `PUBLISH_CERT_FILE`, `PUBLISH_KEY_FILE`, `PUBLISH_EMAIL` and `PUBLISH_ACME_TOS`, checked
  by `engine.publish_problems`. `publish_host` runs after the console checks and before
  hardening; a failure is reported and does not fail the install. Also
  `mg-install publish [--plan | --status]`, `mg-install unpublish` (both recorded in the
  history), `describe`'s `publish` (with the certificate's dates), and
  `uninstall --purge` unpublishes. Both faces have an Access part on the "AI and access"
  screen, and show the address when published.
- **Tested.**
  - `test_publish.py` (31 tests): the domain check, the site, plan, apply and undo, a
    refused site, a failed challenge, the firewall's ports kept and restored byte for
    byte, the hooks, Plesk and another web server, EPEL, and the owner's certificate's
    checks with real openssl certificates.
  - The SDK's tests for `gatewayBaseUrl`, the wizard's tests for the answers, and
    `mg-install.test.sh` for the options, the proxy address and the domain.
  - On real nginx in throwaway Ubuntu 24.04, Debian 12 and Rocky Linux 9 containers,
    publishing with an owner's certificate and stand-in upstreams:
    - `nginx -t` passes, and the key is copied 0600;
    - the console and gateway are reached on one origin, HSTS is sent, and the console's
      CSP passes through;
    - the gateway sees the client's address even when the client claims another;
    - port 80 redirects and serves the challenge;
    - TLS 1.1 is refused and 1.2 accepted, and a 1.1 MB body stops at nginx;
    - publishing again changes nothing, and unpublish leaves no site, state, key or nginx;
    - a Let's Encrypt issue that fails (no ACME server) is reported, with nothing left,
      certbot and EPEL included.
  - Not yet run: a real Let's Encrypt certificate on a public VM with DNS, Midgard's
    firewall loaded by systemd, and a whole published install reached from a browser.
    That is section 8's matrix.

## 8. Testing

Each phase runs on clean virtual machines of every supported distribution (Ubuntu 22.04
and 24.04, Debian 12 and 13, Rocky Linux 9) on x86_64 and aarch64. GitHub's hosted
runners cover Ubuntu on both; the others run in virtual machines started by the test. The
hardening and its undo are tested there only, never on a developer's machine.

## 9. Risks

- **Locking the owner out.** SSH and firewall changes are the riskiest thing the
  installer does. The key check, the five-minute revert and the new-session
  confirmation are there for that; the report-only mode lets an owner see the changes
  first.
- **False alarms in the compromise checks.** They are indicators. Wording and the
  "I have looked" confirmation keep them from being either ignored or alarming.
- **The release's second architecture.** I2 depends on the release pipeline building
  x86_64 on the signing runner (an aarch64 machine), by cross-compiling in the toolchain
  image, with the same reproducibility checks.
- **Distribution differences.** Package names, firewall and update tools differ: each
  module names its commands per family (Debian, Red Hat) and is tested on each.
