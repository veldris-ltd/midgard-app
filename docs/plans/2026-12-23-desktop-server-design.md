# A Midgard server on a Mac or Windows PC: design

**Status:** approved by the owner on 23 December 2026. Built so far: D1's `mg-install`
additions (section 5, "As built") and Windows image (section 2), and D2's check of the
computer (section 3) and Prepare step (section 4), which release builds do not show.
Base: `dev` at `71a214ae`, release v0.1.0-rc.6. Builds on the
[server installer](2026-12-09-server-installer-design.md) and the
[Windows client](2026-12-09-windows-client-design.md). [RC-33] [RF-CL-5] [FR-C-1]

## Goal

From the Midgard client on a powerful enough Mac or Windows PC, a user can choose
**Set up a server on this computer**, answer the installer's questions, and end signed in
to a complete Midgard server running on that machine. No terminal and no Linux knowledge.

The server is the same one a Linux host gets: the same signed release, products, profiles,
checks and ledgers. It is not a cut-down edition.

**The installer is the same one too** (owner requirement, 23 Dec 2026): the design and
functions of the installer already packaged with Midgard, started from the client instead
of from a server's terminal. The client adds only what comes before it (preparing Linux)
and after it (connecting).

## Owner decisions (23 Dec 2026)

| Question | Decision |
|---|---|
| Installer | The same design and functions as the packaged installer; only where it is started from differs |
| Mac | A separate, notarised **Midgard Server** app, downloaded from Veldris. The App Store client offers the option, points to it, then connects |
| Windows | In the Microsoft Store client itself, on WSL 2, in a distribution of Midgard's own |
| Access | Other devices can connect from the first version |
| Running | In the background, starting at sign-in, with a clear Stop and a setting to turn it off |

## Why these shapes

**The server needs Linux.** Its release binaries are Linux only and the install runs on
Docker Compose, systemd and iptables. On both platforms it therefore runs in a Linux
virtual machine, and the existing `mg-install` runs inside it.

**The App Store client cannot do this itself.** Guideline 2.5.2 bars an app from
downloading or installing code that adds features, 2.4.5(iv) bars installing additional
code, and 2.4.5(vii) bars any update route but the store
([App Review Guidelines](https://developer.apple.com/app-store/review/guidelines/)).
A Developer ID app outside the store has none of these limits.

**The Microsoft Store allows it, with conditions**
([Store Policies 7.20](https://learn.microsoft.com/en-us/windows/apps/publish/store-policies)):

- the WSL dependency is stated at the start of the description (10.2.4);
- the app's described function covers what it downloads (10.2.2);
- turning WSL on needs the user's consent and a supported method (10.2.8);
- uninstalling is clean and explained (10.2.7).

This is our reading. The policies do not mention WSL, so certification is still a risk.

## 1. The main technical problem: WSL distributions share one network

Measured on the owner's PC on 23 December 2026 (WSL 3.0.5): `Ubuntu` and `Ubuntu-24.04`
report the same network namespace, `net:[4026531833]`, and both show the `docker0` bridge
that only `Ubuntu-24.04`'s Docker made. Their process namespaces differ.

So a plain install into a second distribution would:

- run a second Docker against the same bridge and the same iptables chains as any Docker
  the user already runs in WSL, each able to break the other;
- expose the server's loopback ports to every other distribution;
- let the installer's firewall hardening block the user's other distributions.

**Design:** inside its distribution, Midgard's Docker and services run in a **network
namespace of their own**, joined to the outside by one virtual link with outbound NAT.
Bridges, iptables chains and loopback ports are then private to Midgard. One forwarder
joins it to Windows.

This is unproven, so it is phase D0. If it fails, the fallback is to refuse to install
where another distribution runs Docker, and to say why.

The Mac does not have this problem: Midgard gets a whole virtual machine.

## 2. The host image

Both platforms start from one new release artefact, `midgard-host-<arch>`: a minimal
Ubuntu 24.04 with systemd, Docker Engine with Compose, Python 3 and nginx, and nothing
else. It is published as a root file system for WSL and as a disk image with its kernel
for the Mac.

- It is built, scanned, given a bill of materials and signed by the release pipeline like
  every other artefact.
- The client verifies it **before** importing it, with the release trust anchor compiled
  into the app (ML-DSA-87). The repository's `crypto/attest` already does this check, and
  the clients already link it.
- Inside, `get.sh` and `mg-install --release` run as on any server, and verify every
  binary again.
- Windows drives are not mounted in the distribution, and it cannot start Windows
  programs.

*As built (the image's part of D1, Windows only).*

- **The names** are `midgard-host-wsl-x86_64` and `midgard-host-wsl-aarch64`. The Mac's disk
  image with its kernel is **not made yet**; it goes with D0's Mac half and D4.
- **The packages are carried, not installed.** The image is Ubuntu's base, unchanged, with
  every pinned package beside it; `/usr/lib/midgard/host-setup` installs them offline on
  the first start. The release then needs neither root nor an emulator, and gives the same
  bytes twice (`deploy/host-image/README.md`).
- **The client's steps** are therefore: verify, import, run `host-setup`, restart the
  distribution, run `get.sh`.
- **Scanned** against Canonical's and Go's advisories, under a licence policy of its own,
  since Ubuntu's programs are largely GPL. A published fix the image lacks blocks a release.
- **Not proven:** a real `wsl --import`, and systemd and Docker running in it. That is D0's.
- **For the owner, before a release carries it:** that licence policy, how the GPL's
  source offer is met, and Canonical's terms for redistributing Ubuntu.

## 3. Is the machine powerful enough?

`mg-install` needs 4 cores, about 7.5 GB of memory and 20 GB of free disk **inside** Linux.
The host needs its own share on top.

| | Smallest offered | With the Granite AI model |
|---|---|---|
| Processor | 4 cores, 64-bit, virtualisation on | 8 cores |
| Memory | 16 GB (8 GB for Midgard) | 32 GB (16 GB for Midgard) |
| Free disk | 40 GB | 60 GB; 100 GB recommended |
| System | macOS 14; Windows 10 2004 or later | same |

WSL gives its virtual machine half the PC's memory by default (measured: 11.7 GB of
23.5 GB). That is only just enough on a 16 GB PC. Raising it means editing `.wslconfig`,
which is global to all the user's distributions, so the client never does that silently:
it shows the change and asks.

The option is always visible. On a machine that falls short, it says what is missing and
offers the Linux server route instead.

*As built (the first part of D2, Windows).*

- **It only looks:** `server_check.rs` in the Windows client starts no program, `wsl.exe`
  included, needs no administrator and changes nothing.
- **Three answers:** ready, ready once the user puts something right (disk space, the
  Windows version, virtualisation in the firmware), or not on this computer (processor,
  memory). A missing WSL, or one older than 0.67.6 (the first with systemd), is setup's to
  put right. What Windows does not say is shown as not known, never as fine.
- **Not offered in release builds.** The sign-in choice shows in debug builds only, until
  the rest is there (section 10).
- **The other two,** the WSL memory limit and disk encryption, are the Prepare step's
  (section 4).

## 4. What the user sees

1. **Sign-in screen**, a third choice beside "Sign in" and "Explore the sample workspace":
   **Set up a server on this computer**. On the Mac, this explains Midgard Server and
   opens its download page; if it is already installed, it opens the app.
2. **Can this computer run it?** Processor, memory, disk, virtualisation and WSL, each
   with a verdict.
3. **Prepare.** What will be installed, where, how much it downloads and how to remove it.
   On Windows without WSL: one administrator prompt, and perhaps a restart, after which
   setup continues where it stopped.
4. **The packaged installer**, in a window of the app. These are the wizard's own pages,
   served by the installer inside Linux, unchanged in look, wording and order: Welcome,
   Server, Use, Products, AI and access, Data, People, Hardening, Review, Install. The
   window has no access to the client's own commands. The authenticator QR code is shown
   once, at the end, as now.
5. **Signed in.** The client fills in the server's address and username.

*As built (the second part of D2, Windows): the download in Prepare.*

- **What it does:** `server_image.rs` in the Windows client downloads this computer's image
  from the app's own release on GitHub, then verifies it with the servers' verifier
  (`crypto/attest`) under the release key compiled into the app. It installs nothing and
  does not use WSL.
- **What is refused, and deleted:** a file altered in any way, another key, a key that a
  trust bundle seen here revokes, the image for the other processor, and any release but
  the app's own. The signature covers the image's name and version; its bill of materials
  now states the version (`mg-sbom --artefact-version`, used by `release.sh`).
- **Where it goes:** `server-image\<version>` in the app's data. An older version's image is
  deleted when a newer one is fetched. A good one is verified again, not downloaded again.
- No published release holds an image yet, so today the download says the release has no
  server for Windows PCs.

*As built (the third part of D2, Windows): the rest of what Prepare shows.*

- **What setup will do:** installs or updates WSL if the check found it missing or old, adds
  Midgard's Linux on the app's drive, and opens the installer; the space to keep free; and
  that Remove comes before uninstalling the app.
- **Two settings, only looked at** (`server_plan.rs`): how much memory WSL may use, from
  `.wslconfig` or WSL's default of half, and whether the disk is encrypted, as Explorer
  knows it, without an administrator. Neither stops the download.
- **Too little memory** shows the exact change to make, that it applies to every Linux
  distribution, and that restarting WSL stops those running. The app does not make it.
- **Not yet:** offering to make that change, the choice to start at sign-in (it belongs to
  the agent, D3), and everything that touches WSL.
- **For D0:** Windows may redirect a Store app's data folder. `wsl.exe` must be given a path
  it can see, for the image and for the distribution.

## 5. The same installer, function for function

There is one installer. The client runs `mg-install` from the signed release's kit and
opens its wizard; it has no install screens or install logic of its own. A change to the
installer therefore reaches Linux servers, Macs and PCs together.

Every function stays available. After the install they are on the client's **This
computer's server** page, which runs the same commands:

| Function | Command | In the client |
|---|---|---|
| Install, resume, repair, change choices | `mg-install wizard` | Set up; Change or repair |
| Check, with a written report | `check --report` | Check this server |
| Status, start, stop, restart | `status`, `start`, `stop`, `restart` | The page itself |
| Service logs | `logs` | Logs |
| Add people | `add-user` | Add a person |
| Back up and restore | `backup`, `restore` | Back up; Restore |
| Upgrade, with restore on failure | the new release's `get.sh` | Update |
| History and whether it holds | `history` | History |
| Hand over administrator passkeys | `handed-over` | Save passkeys, then delete the copies |
| Hardening: plan, apply, undo, confirm | `harden` | Hardening |
| Publish on a domain, unpublish | `publish`, `unpublish` | Access |
| Remove, keeping the data or not | `uninstall [--purge]` | Remove |

The terminal UI, the line-by-line screens and the answers file also still work, from a
terminal opened in Midgard's Linux.

**What behaves differently, and how it is shown.** No screen or choice is hidden. The
hardening screen already marks a module `unsupported` or `blocked` with its reason, and
that is used here:

| Part | On a Mac or PC |
|---|---|
| Hardening: SSH, intrusion protection | SSH already reports "No SSH server is installed". Intrusion protection guards SSH sign-in, so it says the same |
| Hardening: OS and automatic updates | Apply to Midgard's Linux. macOS and Windows keep their own updates |
| Hardening: firewall | Applies inside Midgard's Linux. The confirm step is a button in the client, which does not use the network and so cannot be locked out |
| Hardening: kernel, audit, time | Apply on the Mac. On WSL the kernel is shared with other distributions, so kernel is `unsupported` with that reason; audit and time are settled in D0 |
| Host checks | Describe Midgard's Linux; the client's own check (section 3) covers the Mac or PC |
| Publish on a domain | Works as on a server, through the relay in section 7. The domain must reach this computer, which usually needs a router change, and the page says so |

**Changes `mg-install` needs**, all additions that leave a Linux server's behaviour alone:

- it recognises that it runs in Midgard's Linux on WSL or a Mac, for the reasons above;
- `wizard --embedded` prints its one-time link as JSON for the client, in place of the SSH
  tunnel instructions. The token, loopback, origin and CSP guards stay;
- the commands above gain JSON output where they have none, and `add-user` takes its
  answers without a terminal.

*As built (the installer's part of D1).*

- **Midgard's Linux** is named by one word, `wsl` or `mac`, in `/etc/midgard/hosted`, which
  the host image will carry. Nothing guesses it, so a user's own WSL distribution is
  treated as any other server.
- **The app's window:** `wizard --embedded`, and the wizard's and terminal UI's SSH wording
  swapped where it would be wrong.
- **The firewall** still reverts after five minutes. In Midgard's Linux it is kept from the
  same session, by the wizard's button (`/api/harden-confirm`, refused on a server).
- **Commands:** `--json` for `status`, `backup` and `add-user`, and `--with FILE` for
  `add-user`, `restore` and `uninstall`.
- **Tested** in Ubuntu 24.04 containers, with stand-in services. No real install has been
  run in Midgard's Linux: that needs D0 and the host image.

## 6. Running in the background

| | Windows | Mac |
|---|---|---|
| What runs | A small agent in the client's package | A login agent in Midgard Server |
| Started by | The package's startup task | `SMAppService` |
| Keeps Linux up by | Holding one WSL session open, since WSL stops idle distributions | Owning the virtual machine |
| Seen as | A tray icon | A menu bar item |

- **Start at sign-in** is shown in the Prepare step and can be turned off.
- Stop shuts the services down in order before the virtual machine.
- The client's idle lock and sign-out do not affect the server.
- The server is unavailable while the computer sleeps or nobody is signed in. Setup says
  so, and offers a Linux server to anyone who needs it always on.

## 7. Other devices

Both clients accept only HTTPS, or plain HTTP to the same device. That rule stays, so
other devices need a certificate they can trust.

- **Off until chosen**, on the server page after the install. Until then only this computer
  can reach the server, as the installer's default is today.
- **The server makes its own certificate authority**, for this server only, and a
  certificate for its name and addresses. The key never leaves the virtual machine.
- **Pairing.** Devices shows a QR code and a link holding the address and the authority's
  fingerprint. The client trusts that authority for that server only; nothing is added to
  the device's system trust. A changed authority is refused, not asked about.
- **One relay** in the agent listens on the network port and passes the encrypted stream
  to nginx in the virtual machine. It never sees the contents. It sends each caller's
  address with the PROXY protocol, so the gateway's sign-in limits still work per device.
- **Firewall.** On Windows, one inbound rule for private networks only, behind an
  administrator prompt. On the Mac, the system's own prompt.
- **Browsers** on other devices will warn, because they do not know the authority. Use the
  Midgard app there, or publish on a domain with the installer's own Access choice.

This needs a client update on every platform, the iPhone app included. Older clients can
use the server only from the same computer.

## 8. Update and remove

- **Update** uses the installer's own upgrade: a checked backup, the new release, the
  self-check, and restore if it fails. A new host image keeps the data disk.
- **Backups** are written to a folder the user picks, outside the virtual machine.
- **Remove** offers a backup, then deletes the distribution or virtual machine, the
  startup entry and the firewall rule. It leaves WSL on, and says so.
- Uninstalling the Windows client does not run our code, so it could leave the
  distribution behind. The listing, the setup screen and the server page all say to use
  Remove first.

## 9. Security limits to state plainly

- **The computer's user controls the server.** Any program running as that user can reach
  into the WSL distribution as root, and likewise the Mac's disk image. The audit ledgers
  show tampering; they do not prevent it.
- **At rest**, protection is the server's sealed stores plus BitLocker or FileVault. Setup
  checks that disk encryption is on and warns if not.
- The WSL kernel is shared with the user's other distributions.
- It suits evaluation, development and small teams. The military and healthcare profiles
  show a stronger warning and recommend a dedicated Linux server.
- The release itself is still a pre-release (GA is conditional), and setup says so.

## 10. Phases

| Phase | What | Done when |
|---|---|---|
| D0 | Prove the risky parts by hand: Midgard in its own network namespace under WSL, and in a virtual machine on a Mac | rc.6 installs and passes its self-check in both, and on Windows a second distribution's Docker keeps working throughout |
| D1 | The host image in the release pipeline; the `mg-install` additions in section 5 | A signed image from a release candidate imports and installs, and the installer's existing tests still pass unchanged |
| D2 | Windows: the checks, WSL setup, the packaged installer in its window, first sign-in | A clean Windows 11 PC goes from the Store package to signed in, with no terminal |
| D3 | Windows: the agent, and the server page with every function in section 5 | Each function gives the same result as on a Linux server. It survives a restart, a failed update restores, and Remove leaves nothing of Midgard's |
| D4 | Midgard Server for Mac, with the same installer and functions as D2 and D3; the client's new choice | The same tests pass on Apple silicon and Intel, with a notarised build |
| D5 | Other devices: authority, relay, pairing, on all four clients | An iPhone and a second PC pair and sign in, and an impostor server is refused |

"First version" means D0 to D5 together: nothing is announced before D5. Each phase is
one or more pull requests to `dev`.

**Who and where.** D0's Mac half, D4 and D5's Apple half need a Mac, so they are Phill's
or need a Mac runner. D0's Windows half must **not** run on the PC that hosts the signing
runner: its WSL shares the network described in section 1. It needs another PC, or a
Windows virtual machine that supports nested virtualisation.

## 11. To confirm in D0

- Whether the audit and time modules work under WSL.
- The network namespace in section 1, with systemd and Docker, across a WSL restart.
- That Windows on ARM works as x64 does.
- That a packaged Store app can start an elevated `wsl --install` and resume afterwards.
- That Apple's App Transport Security accepts a pinned private authority for an address on
  the local network, and which permission prompt iOS shows.
- That Apple accepts the App Store client linking to Midgard Server. If not, the client
  shows instructions without a link.
