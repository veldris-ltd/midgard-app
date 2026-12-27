"""Host hardening for a Midgard server: `sudo mg-install harden`.

Eight modules (docs/plans/2026-12-09-server-installer-design.md, section 3). Each one:

  plan    says exactly what it would change, before and after, and changes nothing;
  apply   makes those changes, recording each in the journal as it goes;
  undo    (`harden --undo`) puts back what the journal recorded, newest first.

SSH and the firewall can lock the owner out, so they carry a net: before either is
applied a revert is scheduled for five minutes later, and only `harden --confirm`, run
from a different login session (which proves a new SSH sign-in still works), cancels it.
The SSH module also refuses to start unless the person running it has a key to sign in
with.

Every read, write and command goes through one Host object, so the tests run each module
against a folder and a stand-in for the system's commands.

    harden.py plan [--json] [MODULE...]        what each module would change
    harden.py apply MODULE...                  change it, recorded
    harden.py undo [MODULE...]                 put it back, newest change first
    harden.py confirm                          keep an SSH or firewall change
    harden.py revert-pending                   what the scheduled revert runs
    harden.py status [--json]                  what is applied, and what waits

Standard library only, Python 3.8 or later. [RC-33] [NFR-SEC-1]
"""

import argparse
import datetime as dt
import json
import os
import re
import secrets
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Callable, Dict, List, Optional, Tuple

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from hostcheck import SYSCTL_BASELINE  # noqa: E402  (one baseline, checked and set)

STATE_DIR = "/var/lib/midgard/harden"
REVERT_SECONDS = 300
REVERT_UNIT = "midgard-harden-revert"
FIREWALL_FILE = "/etc/midgard/firewall.nft"
FIREWALL_UNIT = "/etc/systemd/system/midgard-firewall.service"
SSH_DROPIN = "/etc/ssh/sshd_config.d/10-midgard-hardening.conf"
SYSCTL_FILE = "/etc/sysctl.d/60-midgard-hardening.conf"
AUDIT_RULES = "/etc/audit/rules.d/60-midgard.rules"
APT_AUTO = "/etc/apt/apt.conf.d/52midgard-auto-upgrades"
# Written by `mg-install publish` (publish.py) while Midgard is published on a domain: the
# firewall then lets HTTPS in, and port 80 only while a certificate is being issued.
PUBLISH_STATE = "/etc/midgard/publish.json"
# One word, `wsl` or `mac`, in the Linux the Midgard clients run a server in on a user's own
# computer (mg-install's HOST_FILE; docs/plans/2026-12-23-desktop-server-design.md).
HOSTED_FILE = "/etc/midgard/hosted"

Runner = Callable[[List[str], Optional[str]], Tuple[int, str]]


class HardenError(Exception):
    """A module cannot be applied as asked; nothing further is changed."""


class Host:
    """The server, as the modules see it: files under `root`, commands through `runner`
    (args, stdin -> status, output). The real one is `/` and subprocess."""

    def __init__(self, root: str = "/", runner: Optional[Runner] = None, env: Optional[Dict[str, str]] = None):
        self.root = Path(root)
        self._runner = runner or self._run
        self.env = dict(os.environ if env is None else env)

    @staticmethod
    def _run(args: List[str], stdin: Optional[str]) -> Tuple[int, str]:
        if not shutil.which(args[0]):
            return 127, f"{args[0]}: not installed"
        try:
            done = subprocess.run(args, input=stdin, capture_output=True, text=True, timeout=1800,
                                  env={**os.environ, "LC_ALL": "C", "DEBIAN_FRONTEND": "noninteractive"})
        except (OSError, subprocess.TimeoutExpired) as e:
            return 1, str(e)
        return done.returncode, (done.stdout or "") + (done.stderr or "")

    def run(self, *args: str, stdin: Optional[str] = None) -> Tuple[int, str]:
        return self._runner(list(args), stdin)

    def must(self, *args: str, stdin: Optional[str] = None) -> str:
        rc, out = self.run(*args, stdin=stdin)
        if rc != 0:
            raise HardenError(f"`{' '.join(shlex.quote(a) for a in args)}` failed ({rc}): {out.strip()[-500:]}")
        return out

    def has(self, command: str) -> bool:
        return self.run("sh", "-c", f"command -v {shlex.quote(command)}")[0] == 0

    def path(self, p: str) -> Path:
        return self.root / p.lstrip("/")

    def read(self, p: str) -> Optional[bytes]:
        try:
            return self.path(p).read_bytes()
        except OSError:
            return None

    def text(self, p: str) -> Optional[str]:
        b = self.read(p)
        return None if b is None else b.decode("utf-8", errors="replace")

    def write(self, p: str, data: bytes, mode: int = 0o644) -> None:
        target = self.path(p)
        target.parent.mkdir(parents=True, exist_ok=True)
        tmp = target.with_name(f".{target.name}.midgard-new")
        with open(tmp, "wb") as f:
            f.write(data)
        os.chmod(tmp, mode)
        os.replace(tmp, target)

    def remove(self, p: str) -> None:
        try:
            self.path(p).unlink()
        except FileNotFoundError:
            pass

    def mode(self, p: str) -> Optional[int]:
        try:
            return self.path(p).stat().st_mode & 0o7777
        except OSError:
            return None

    # ---- the distribution ---------------------------------------------------------------
    def os_release(self) -> Dict[str, str]:
        out = {}
        for line in (self.text("/etc/os-release") or "").splitlines():
            if "=" in line:
                k, v = line.split("=", 1)
                out[k.strip()] = v.strip().strip('"')
        return out

    def family(self) -> str:
        osr = self.os_release()
        ids = {osr.get("ID", "")} | set(osr.get("ID_LIKE", "").split())
        if ids & {"debian", "ubuntu"}:
            return "debian"
        if ids & {"rhel", "fedora", "centos", "rocky", "almalinux"}:
            return "redhat"
        return "unknown"

    def packages(self) -> set:
        if self.family() == "debian":
            rc, out = self.run("dpkg-query", "-W", "-f", "${db:Status-Abbrev} ${Package}\n")
            return {line.split()[-1] for line in out.splitlines() if rc == 0 and line.startswith("ii")}
        rc, out = self.run("rpm", "-qa", "--qf", "%{NAME}\n")
        return set(out.split()) if rc == 0 else set()

    def install(self, names: List[str]) -> None:
        if self.family() == "debian":
            self.must("apt-get", "update", "-q")
            self.must("apt-get", "install", "-y", "-q", "--no-install-recommends", *names)
        else:
            self.must("dnf", "-y", "-q", "install", *names)

    def uninstall(self, names: List[str]) -> None:
        # Purged on Debian: what a module added leaves no configuration behind.
        if self.family() == "debian":
            self.must("apt-get", "purge", "-y", "-q", *names)
        else:
            self.must("dnf", "-y", "-q", "remove", *names)

    # ---- services ------------------------------------------------------------------------
    def systemd(self) -> bool:
        return self.path("/run/systemd/system").is_dir()

    def service(self, name: str) -> Dict[str, bool]:
        enabled = self.run("systemctl", "is-enabled", "--quiet", name)[0] == 0
        active = self.systemd() and self.run("systemctl", "is-active", "--quiet", name)[0] == 0
        return {"enabled": enabled, "active": active}

    def start(self, name: str) -> None:
        if self.systemd():
            self.must("systemctl", "enable", "--now", name)
        else:
            self.must("systemctl", "enable", name)

    def set_service(self, name: str, enabled: bool, active: bool) -> None:
        self.run("systemctl", "enable" if enabled else "disable", name)
        if self.systemd():
            self.run("systemctl", "start" if active else "stop", name)

    def reload(self, name: str) -> None:
        if self.systemd():
            self.must("systemctl", "reload-or-restart", name)


# ---- the journal -------------------------------------------------------------------------


class Journal:
    """What each apply changed, so undo can put it back. A list of runs, newest last; each
    run lists its modules' actions in the order they happened. Files' earlier contents are
    kept beside it. The folder is root's only."""

    def __init__(self, host: Host, state_dir: str = STATE_DIR):
        self.host = host
        self.dir = state_dir
        self.file = f"{state_dir}/journal.json"
        raw = host.text(self.file)
        self.data = json.loads(raw) if raw else {"runs": [], "pending": None}
        self.run: Optional[dict] = None

    def save(self) -> None:
        self.host.path(self.dir).mkdir(parents=True, exist_ok=True)
        os.chmod(self.host.path(self.dir), 0o700)
        self.host.write(self.file, (json.dumps(self.data, indent=2) + "\n").encode(), 0o600)

    def begin(self, modules: List[str]) -> None:
        self.run = {"id": dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ"),
                    "time": dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds"),
                    "user": self.host.env.get("SUDO_USER") or "root", "modules": {m: [] for m in modules}}
        self.data["runs"].append(self.run)
        self.save()

    def record(self, module: str, action: dict) -> None:
        assert self.run is not None
        self.run["modules"][module].append(action)
        self.save()

    def keep_file(self, module: str, path: str) -> None:
        """Record a file's present content (or absence) before it is changed."""
        if any(a["kind"] == "file" and a["path"] == path for a in self.run["modules"][module]):
            return
        before = self.host.read(path)
        action = {"kind": "file", "path": path, "existed": before is not None, "mode": self.host.mode(path)}
        # The folders the write will create, deepest first, so undo can take them away again.
        made, parent = [], os.path.dirname(path)
        while parent not in ("", "/") and not self.host.path(parent).exists():
            made.append(parent)
            parent = os.path.dirname(parent)
        if made:
            action["made_dirs"] = made
        if before is not None:
            name = f"files/{self.run['id']}-{secrets.token_hex(4)}"
            self.host.path(f"{self.dir}/files").mkdir(parents=True, exist_ok=True)
            self.host.write(f"{self.dir}/{name}", before, 0o600)
            action["backup"] = name
        self.record(module, action)

    def applied(self) -> Dict[str, dict]:
        """Each module's newest run that has not been undone."""
        out: Dict[str, dict] = {}
        for run in self.data["runs"]:
            for module, actions in run["modules"].items():
                if actions and not run.get("undone", {}).get(module):
                    out[module] = run
        return out


# ---- the modules -------------------------------------------------------------------------


def hosted(host: Host) -> Optional[str]:
    """`wsl` or `mac` in Midgard's own Linux on a user's computer, else None."""
    word = host.text(HOSTED_FILE)
    return word.strip() if word is not None and word.strip() in ("wsl", "mac") else None


class Module:
    id = ""
    title = ""
    summary = ""
    risky = False          # can lock the owner out: applied under the revert net
    undoable = True

    def __init__(self, host: Host, options: Optional[Dict[str, str]] = None):
        self.h = host
        self.o = options or {}

    def plan(self) -> dict:
        """{status: ready|done|blocked|unsupported, why, changes: [{what, before, after}]}"""
        raise NotImplementedError

    def apply(self, j: Journal) -> None:
        raise NotImplementedError

    # helpers -----------------------------------------------------------------------------
    def file_change(self, path: str, new: str) -> Optional[dict]:
        old = self.h.text(path)
        if old == new:
            return None
        return {"what": path, "before": old if old is not None else "(no file)", "after": new}

    def put(self, j: Journal, path: str, content: str, mode: int = 0o644) -> None:
        j.keep_file(self.id, path)
        self.h.write(path, content.encode(), mode)

    def add_packages(self, j: Journal, names: List[str]) -> None:
        missing = [n for n in names if n not in self.h.packages()]
        if not missing:
            return
        before = self.h.packages()
        self.h.install(missing)
        after = self.h.packages()
        j.record(self.id, {"kind": "packages", "added": sorted(after - before), "removed": sorted(before - after)})

    def enable(self, j: Journal, unit: str) -> None:
        j.record(self.id, {"kind": "service", "name": unit, **self.h.service(unit)})
        self.h.start(unit)

    def result(self, changes: List[dict], why: str = "") -> dict:
        changes = [c for c in changes if c]
        return {"status": "ready" if changes else "done", "why": why if changes else (why or "Already as the baseline wants."),
                "changes": changes}

    @staticmethod
    def blocked(why: str) -> dict:
        return {"status": "blocked", "why": why, "changes": []}

    @staticmethod
    def unsupported(why: str) -> dict:
        return {"status": "unsupported", "why": why, "changes": []}

    def no_ssh_here(self) -> bool:
        """Midgard's own Linux, which has no SSH server unless someone added one."""
        return hosted(self.h) is not None and not self.h.text("/etc/ssh/sshd_config")


class Updates(Module):
    id, title = "updates", "Operating system updates"
    summary = "Installs the updates waiting now. A reboot is offered when one is needed, never forced."
    undoable = False

    def pending(self) -> List[str]:
        # From the package lists as they are: a plan only reads (apply refreshes them).
        if self.h.family() == "debian":
            rc, out = self.h.run("apt-get", "-s", "-q", "upgrade")
            return re.findall(r"^Inst (\S+)", out, re.M) if rc == 0 else []
        rc, out = self.h.run("dnf", "-q", "--cacheonly", "check-update")
        return [l.split()[0] for l in out.splitlines() if rc == 100 and l and not l.startswith(" ")]

    def plan(self) -> dict:
        if self.h.family() == "unknown":
            return {"status": "unsupported", "why": "Not a Debian or Red Hat family system.", "changes": []}
        names = self.pending()
        if not names:
            return self.result([])
        return self.result([{"what": f"{len(names)} package update(s)", "before": "waiting",
                             "after": ", ".join(names[:20]) + (" …" if len(names) > 20 else "")}],
                           "Updates are not undone: an older package is not put back.")

    def apply(self, j: Journal) -> None:
        if self.h.family() == "debian":
            self.h.must("apt-get", "update", "-q")
            self.h.must("apt-get", "upgrade", "-y", "-q", "-o", "Dpkg::Options::=--force-confold")
        else:
            self.h.must("dnf", "-y", "-q", "upgrade")
        reboot = self.h.path("/var/run/reboot-required").exists() or \
            (self.h.family() == "redhat" and self.h.run("needs-restarting", "-r")[0] == 1)
        j.record(self.id, {"kind": "note", "text": "Updates installed." + (" A reboot is needed." if reboot else "")})


class SSH(Module):
    id, title = "ssh", "SSH"
    summary = ("Keys only: no root and no password sign-in, modern ciphers only. Only once your own key "
               "works, and reverted by itself unless you confirm from a new SSH session within five minutes.")
    risky = True
    CONTENT = """# Written by mg-install harden (the SSH module); `mg-install harden --undo ssh` removes it.
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
PubkeyAuthentication yes
PermitEmptyPasswords no
X11Forwarding no
MaxAuthTries 3
LoginGraceTime 30
KexAlgorithms sntrup761x25519-sha512@openssh.com,curve25519-sha256,curve25519-sha256@libssh.org
Ciphers chacha20-poly1305@openssh.com,aes256-gcm@openssh.com,aes128-gcm@openssh.com
MACs hmac-sha2-512-etm@openssh.com,hmac-sha2-256-etm@openssh.com
"""

    def who(self) -> Tuple[str, Optional[str]]:
        user = self.h.env.get("SUDO_USER") or ""
        home = None
        for line in (self.h.text("/etc/passwd") or "").splitlines():
            f = line.split(":")
            if len(f) >= 6 and f[0] == user:
                home = f[5]
        return user, home

    def plan(self) -> dict:
        if not self.h.text("/etc/ssh/sshd_config"):
            return {"status": "unsupported", "why": "No SSH server is installed.", "changes": []}
        if not re.search(r"^\s*Include\s+/etc/ssh/sshd_config\.d/\*\.conf", self.h.text("/etc/ssh/sshd_config") or "", re.M | re.I):
            return self.blocked("sshd_config does not include /etc/ssh/sshd_config.d/*.conf, so a drop-in would not apply.")
        user, home = self.who()
        if not user or user == "root":
            return self.blocked("You are signed in as root. Make an account of your own with sudo and an SSH key, "
                                "sign in with it, and run this again: root sign-in is about to be turned off.")
        keys = [l for l in (self.h.text(f"{home}/.ssh/authorized_keys") or "").splitlines()
                if l.strip() and not l.lstrip().startswith("#")] if home else []
        if not keys:
            return self.blocked(f"{user} has no key in ~/.ssh/authorized_keys. Add yours and sign in with it first: "
                                "password sign-in is about to be turned off.")
        # The settings sshd actually runs with may already be these.
        return self.result([self.file_change(SSH_DROPIN, self.CONTENT)],
                           f"{user} has {len(keys)} key(s). Reverted unless confirmed from a new session in 5 minutes.")

    def apply(self, j: Journal) -> None:
        p = self.plan()
        if p["status"] == "blocked":
            raise HardenError(p["why"])
        self.put(j, SSH_DROPIN, self.CONTENT, 0o644)
        rc, out = self.h.run("sshd", "-t")
        if rc != 0:
            raise HardenError(f"sshd refused the settings ({out.strip()[-300:]}); they were not applied")
        unit = "ssh" if self.h.family() == "debian" else "sshd"
        j.record(self.id, {"kind": "reload", "name": unit})
        self.h.reload(unit)


class Firewall(Module):
    id, title = "firewall", "Firewall"
    summary = ("nftables, default-deny inbound, with SSH allowed (and HTTPS while Midgard is published). Docker's "
               "own rules are kept. Reverted by itself unless you confirm from a new SSH session within five minutes.")
    risky = True

    def ssh_ports(self) -> List[int]:
        if self.no_ssh_here():
            return []
        rc, out = self.h.run("sshd", "-T")
        ports = sorted({int(p) for p in re.findall(r"^port (\d+)", out, re.M)}) if rc == 0 else []
        return ports or [22]

    def published(self) -> bool:
        return self.h.read(PUBLISH_STATE) is not None

    def rules(self) -> str:
        ports = self.ssh_ports() + [int(p) for p in self.o.get("open_ports", "").split() if p.isdigit()]
        if self.published():
            ports.append(443)
        allow = ", ".join(str(p) for p in sorted(set(ports)))
        # nft has no empty set: with no port to allow, the line is left out.
        accept = f"tcp dport {{ {allow} }} accept\n        " if allow else ""
        return f"""#!/usr/sbin/nft -f
# Written by mg-install harden (the firewall module). Default-deny inbound; SSH allowed,
# and HTTPS while Midgard is published. The `acme` set is empty except while a
# certificate is issued or renewed (port 80, added and removed by certbot's hooks).
# Its own table only: Docker's tables and every other rule are left alone.
table inet midgard_filter
delete table inet midgard_filter
table inet midgard_filter {{
    set acme {{
        type inet_service
    }}
    chain input {{
        type filter hook input priority filter; policy drop;
        iif "lo" accept
        ct state established,related accept
        ct state invalid drop
        meta l4proto {{ 1, 58 }} accept
        {accept}tcp dport @acme accept
    }}
}}
"""

    UNIT = """[Unit]
Description=Midgard host firewall (default-deny inbound, SSH allowed)
Wants=network-pre.target
Before=network-pre.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/sbin/nft -f /etc/midgard/firewall.nft
ExecStop=/usr/sbin/nft delete table inet midgard_filter

[Install]
WantedBy=multi-user.target
"""

    def plan(self) -> dict:
        if self.h.run("ufw", "status")[1].find("Status: active") >= 0 or \
                self.h.run("firewall-cmd", "--state")[1].strip() == "running":
            return {"status": "done", "why": "ufw or firewalld is already on: it is left as it is.", "changes": []}
        changes = [self.file_change(FIREWALL_FILE, self.rules()), self.file_change(FIREWALL_UNIT, self.UNIT)]
        if not self.h.has("nft") and "nftables" not in self.h.packages():
            changes.append({"what": "package", "before": "(not installed)", "after": "nftables"})
        if hosted(self.h):
            ports = self.ssh_ports()
            said = "nftables, default-deny inbound. Docker's own rules are kept. Reverted by itself unless you keep it within five minutes."
            return {"summary": said, **self.result(changes, (f"Allows SSH on {', '.join(map(str, ports))}. " if ports else "Allows nothing in: no SSH server is installed. ")
                               + "Reverted unless kept with a second step within 5 minutes.")}
        return self.result(changes, f"Allows SSH on {', '.join(map(str, self.ssh_ports()))}. "
                                    "Reverted unless confirmed from a new session in 5 minutes.")

    def apply(self, j: Journal) -> None:
        self.add_packages(j, ["nftables"])
        self.put(j, FIREWALL_FILE, self.rules(), 0o644)
        rc, out = self.h.run("nft", "-c", "-f", str(self.h.path(FIREWALL_FILE)))
        if rc != 0:
            raise HardenError(f"nft refused the rules ({out.strip()[-300:]})")
        self.put(j, FIREWALL_UNIT, self.UNIT, 0o644)
        self.h.run("systemctl", "daemon-reload")
        self.enable(j, "midgard-firewall.service")


class AutoUpdates(Module):
    id, title = "auto-updates", "Automatic updates"
    summary = "Security updates installed daily (unattended-upgrades, or dnf-automatic), with an optional reboot window."

    def apt_conf(self) -> str:
        window = self.o.get("reboot_time", "")
        out = ['// Written by mg-install harden (the automatic updates module).',
               'APT::Periodic::Update-Package-Lists "1";', 'APT::Periodic::Unattended-Upgrade "1";',
               'APT::Periodic::AutocleanInterval "7";']
        if re.fullmatch(r"\d\d:\d\d", window):
            out += ['Unattended-Upgrade::Automatic-Reboot "true";', f'Unattended-Upgrade::Automatic-Reboot-Time "{window}";']
        return "\n".join(out) + "\n"

    def dnf_conf(self) -> Optional[str]:
        conf = self.h.text("/etc/dnf/automatic.conf")
        if conf is None:
            return None
        conf = re.sub(r"(?m)^upgrade_type\s*=.*$", "upgrade_type = security", conf)
        conf = re.sub(r"(?m)^apply_updates\s*=.*$", "apply_updates = yes", conf)
        if re.fullmatch(r"\d\d:\d\d", self.o.get("reboot_time", "")):
            conf = re.sub(r"(?m)^reboot\s*=.*$", "reboot = when-needed", conf)
        return conf

    def plan(self) -> dict:
        fam = self.h.family()
        if fam == "debian":
            changes = [self.file_change(APT_AUTO, self.apt_conf())]
            if "unattended-upgrades" not in self.h.packages():
                changes.append({"what": "package", "before": "(not installed)", "after": "unattended-upgrades"})
            return self.result(changes)
        if fam == "redhat":
            if "dnf-automatic" not in self.h.packages():
                return self.result([{"what": "package", "before": "(not installed)", "after": "dnf-automatic, security updates applied daily"}])
            conf = self.dnf_conf()
            timer = self.h.service("dnf-automatic.timer")
            return self.result([self.file_change("/etc/dnf/automatic.conf", conf) if conf else None,
                                None if timer["enabled"] else {"what": "dnf-automatic.timer", "before": "off", "after": "on"}])
        return {"status": "unsupported", "why": "Not a Debian or Red Hat family system.", "changes": []}

    def apply(self, j: Journal) -> None:
        if self.h.family() == "debian":
            self.add_packages(j, ["unattended-upgrades"])
            self.put(j, APT_AUTO, self.apt_conf())
        else:
            self.add_packages(j, ["dnf-automatic"])
            conf = self.dnf_conf()
            if conf is not None:
                self.put(j, "/etc/dnf/automatic.conf", conf)
            self.enable(j, "dnf-automatic.timer")


class Intrusion(Module):
    id, title = "intrusion", "Intrusion protection"
    summary = "Blocks addresses that keep guessing SSH passwords: sshguard, or fail2ban where the distribution prefers it."

    def tool(self) -> str:
        return "sshguard" if self.h.family() == "debian" else "fail2ban"

    def plan(self) -> dict:
        fam = self.h.family()
        if fam == "unknown":
            return {"status": "unsupported", "why": "Not a Debian or Red Hat family system.", "changes": []}
        if self.no_ssh_here():
            return self.unsupported("No SSH server is installed, so there are no SSH sign-ins to protect.")
        tool = self.tool()
        if self.h.service("sshguard")["active"] or self.h.service("fail2ban")["active"]:
            return self.result([])
        changes = []
        if tool not in self.h.packages():
            if fam == "redhat" and self.h.run("dnf", "-q", "info", "fail2ban")[0] != 0:
                return self.blocked("fail2ban is in EPEL, which is not enabled here. Enable EPEL "
                                    "(dnf install epel-release) if your policy allows it, then run this again.")
            changes.append({"what": "package", "before": "(not installed)", "after": tool})
        if fam == "redhat":
            changes.append(self.file_change("/etc/fail2ban/jail.d/60-midgard.local", self.JAIL))
        changes.append({"what": f"{tool} service", "before": "off", "after": "on"})
        return self.result(changes)

    JAIL = "# Written by mg-install harden (the intrusion module).\n[sshd]\nenabled = true\nbackend = systemd\nmaxretry = 5\nbantime = 1h\n"

    def apply(self, j: Journal) -> None:
        tool = self.tool()
        self.add_packages(j, [tool])
        if tool == "fail2ban":
            self.put(j, "/etc/fail2ban/jail.d/60-midgard.local", self.JAIL)
        self.enable(j, tool)


class Kernel(Module):
    id, title = "kernel", "Kernel and network"
    summary = ("A sysctl baseline: no source routing or redirects, SYN cookies, strict reverse-path filtering, "
               "restricted kernel pointers and dmesg, protected links, full address-space randomisation.")

    @staticmethod
    def want(v) -> str:
        return v[0] if isinstance(v, tuple) else v

    def current(self, key: str) -> Optional[str]:
        raw = self.h.text("/proc/sys/" + key.replace(".", "/"))
        return raw.strip() if raw is not None else None

    def content(self) -> str:
        lines = ["# Written by mg-install harden (the kernel module); `mg-install harden --undo kernel` removes it.",
                 "# IP forwarding is not touched: Docker needs it."]
        lines += [f"{k} = {self.want(v)}" for k, v in SYSCTL_BASELINE.items()]
        return "\n".join(lines) + "\n"

    def plan(self) -> dict:
        if hosted(self.h) == "wsl":
            return self.unsupported("Windows runs one Linux kernel for every WSL distribution, so these settings "
                                    "would change the others too.")
        changes = []
        for key, want in SYSCTL_BASELINE.items():
            now = self.current(key)
            ok = now in want if isinstance(want, tuple) else now == want
            if not ok:
                changes.append({"what": key, "before": now if now is not None else "(not here)", "after": self.want(want)})
        if self.h.text(SYSCTL_FILE) != self.content():
            changes.append(self.file_change(SYSCTL_FILE, self.content()))
        return self.result(changes)

    def apply(self, j: Journal) -> None:
        j.record(self.id, {"kind": "sysctl", "before": {k: self.current(k) for k in SYSCTL_BASELINE}})
        self.put(j, SYSCTL_FILE, self.content())
        for key, want in SYSCTL_BASELINE.items():
            self.h.run("sysctl", "-q", "-w", f"{key}={self.want(want)}")


class Audit(Module):
    id, title = "audit", "Audit"
    summary = "auditd, with rules that record changes to Midgard's folders and keys, Docker, sudo and SSH."

    def rules(self) -> str:
        folder = self.o.get("install_dir") or "/opt/midgard"
        return f"""## Written by mg-install harden (the audit module); `mg-install harden --undo audit` removes it.
-w {folder} -p wa -k midgard
-w /etc/midgard -p wa -k midgard
-w /var/lib/midgard -p wa -k midgard
-w /etc/docker -p wa -k docker
-w /usr/bin/docker -p x -k docker
-w /etc/sudoers -p wa -k sudo
-w /etc/sudoers.d -p wa -k sudo
-w /etc/ssh/sshd_config -p wa -k sshd
-w /etc/ssh/sshd_config.d -p wa -k sshd
"""

    def package(self) -> str:
        return "auditd" if self.h.family() == "debian" else "audit"

    def plan(self) -> dict:
        if self.h.family() == "unknown":
            return {"status": "unsupported", "why": "Not a Debian or Red Hat family system.", "changes": []}
        changes = [self.file_change(AUDIT_RULES, self.rules())]
        if self.package() not in self.h.packages():
            changes.append({"what": "package", "before": "(not installed)", "after": self.package()})
        if not self.h.service("auditd")["active"]:
            changes.append({"what": "auditd service", "before": "off", "after": "on"})
        return self.result(changes)

    def apply(self, j: Journal) -> None:
        self.add_packages(j, [self.package()])
        self.put(j, AUDIT_RULES, self.rules(), 0o640)
        self.enable(j, "auditd")
        if self.h.systemd():
            self.h.run("augenrules", "--load")


class Time(Module):
    id, title = "time", "Time"
    summary = "chrony keeps the clock in sync; signatures, tokens and the audit ledger all depend on it."

    def synced(self) -> bool:
        return "yes" in self.h.run("timedatectl", "show", "-p", "NTPSynchronized", "--value")[1]

    def plan(self) -> dict:
        if "chrony" in self.h.packages() and self.h.service("chronyd" if self.h.family() == "redhat" else "chrony")["active"]:
            return self.result([])
        if self.synced():
            return {"status": "done", "why": "The clock is already in sync (another time service keeps it).", "changes": []}
        return self.result([{"what": "package", "before": "(not installed)" if "chrony" not in self.h.packages() else "installed, off",
                             "after": "chrony, running"}])

    def apply(self, j: Journal) -> None:
        self.add_packages(j, ["chrony"])
        self.enable(j, "chronyd" if self.h.family() == "redhat" else "chrony")


MODULES = [Updates, SSH, Firewall, AutoUpdates, Intrusion, Kernel, Audit, Time]
BY_ID = {m.id: m for m in MODULES}


# ---- running them ------------------------------------------------------------------------


def sshd_ancestor(host: Host, pid: str = "self") -> Optional[str]:
    """The PID of the nearest sshd above this process: one per SSH sign-in."""
    for _ in range(64):
        stat = host.text(f"/proc/{pid}/stat")
        if not stat or ")" not in stat:
            return None
        name = stat[stat.index("(") + 1:stat.rindex(")")]
        fields = stat[stat.rindex(")") + 2:].split()
        if name.startswith("sshd") and pid != "self":
            return pid
        if not fields or fields[1] in ("0", "1"):
            return None
        pid = fields[1]
    return None


def session_id(host: Host) -> str:
    """This login's session, which `sudo` keeps: the kernel's audit session id, else the
    sshd serving this sign-in, else the SSH connection. `unknown` when none is known."""
    sid = (host.text("/proc/self/sessionid") or "").strip()
    if sid and sid != "4294967295":
        return "audit:" + sid
    sshd = sshd_ancestor(host)
    if sshd:
        return "sshd:" + sshd
    conn = host.env.get("SSH_CONNECTION")
    return "ssh:" + conn if conn else "unknown"


def plan(host: Host, ids: List[str], options: Dict[str, str]) -> List[dict]:
    out = []
    for mid in ids:
        m = BY_ID[mid](host, options)
        try:
            p = m.plan()
        except HardenError as e:
            p = Module.blocked(str(e))
        out.append({"id": mid, "title": m.title, "summary": m.summary, "risky": m.risky, "undoable": m.undoable, **p})
    return out


def schedule_revert(host: Host) -> str:
    """The net: a revert in five minutes, whatever happens to this session."""
    me = os.path.abspath(__file__)
    cmd = [sys.executable, "-I", me, "revert-pending"]
    if host.systemd():
        host.run("systemctl", "stop", f"{REVERT_UNIT}.timer")
        host.run("systemctl", "reset-failed", f"{REVERT_UNIT}.service")
        rc, out = host.run("systemd-run", f"--unit={REVERT_UNIT}", f"--on-active={REVERT_SECONDS}",
                           "--timer-property=AccuracySec=1s", *cmd)
        if rc == 0:
            return "systemd"
    rc, out = host.run("sh", "-c", f"nohup setsid sh -c 'sleep {REVERT_SECONDS}; exec {' '.join(shlex.quote(c) for c in cmd)}' >/dev/null 2>&1 &")
    if rc != 0:
        raise HardenError("the revert could not be scheduled, so nothing was changed: " + out.strip())
    return "sleep"


def cancel_revert(host: Host) -> None:
    host.run("systemctl", "stop", f"{REVERT_UNIT}.timer")


def apply(host: Host, ids: List[str], options: Dict[str, str], say: Callable[[str], None] = print) -> dict:
    """Apply the modules in the order given. The risky ones go under the net."""
    if host.env.get("MIDGARD_HARDEN_ALLOW_NON_ROOT") != "1" and os.geteuid() != 0:
        raise HardenError("Hardening changes the system: run it with sudo.")
    j = Journal(host)
    if j.data.get("pending"):
        raise HardenError("An SSH or firewall change waits for confirmation: confirm it from a new session "
                          "(sudo mg-install harden --confirm), or let it revert, first.")
    plans = {p["id"]: p for p in plan(host, ids, options)}
    todo = [m for m in ids if plans[m]["status"] == "ready"]
    for m in ids:
        if plans[m]["status"] != "ready":
            say(f"{BY_ID[m].title}: {plans[m]['why']}")
    if not todo:
        return {"applied": [], "pending": None}
    risky = [m for m in todo if BY_ID[m].risky]
    # In Midgard's own Linux the client runs commands without the network, so a firewall
    # change cannot lock it out and needs no second sign-in to prove that. The revert is
    # scheduled all the same, and `confirm` keeps the change.
    if risky and session_id(host) == "unknown" and not hosted(host):
        for m in risky:
            say(f"{BY_ID[m].title}: not applied. This session cannot be told apart from a new one, so the "
                "confirm-from-a-new-session net cannot work here; run it from an SSH session.")
        todo = [m for m in todo if m not in risky]
        risky = []
        if not todo:
            return {"applied": [], "pending": None}
    if risky:
        j.data["pending"] = {"modules": risky, "session": session_id(host),
                             "until": (dt.datetime.now(dt.timezone.utc) + dt.timedelta(seconds=REVERT_SECONDS)).isoformat(timespec="seconds")}
        j.save()
        j.data["pending"]["how"] = schedule_revert(host)
        j.save()
    j.begin(todo)
    done = []
    for m in todo:
        mod = BY_ID[m](host, options)
        try:
            mod.apply(j)
        except HardenError as e:
            say(f"{mod.title}: failed, so it is put back: {e}")
            undo_actions(host, j.run["modules"][m])
            j.run.setdefault("undone", {})[m] = True
            j.save()
            if m in risky:
                risky.remove(m)
            continue
        done.append(m)
        say(f"{mod.title}: applied.")
    if not risky:
        cancel_revert(host)
        j.data["pending"] = None
        j.save()
    return {"applied": done, "pending": j.data["pending"]}


def undo_actions(host: Host, actions: List[dict], state_dir: str = STATE_DIR) -> None:
    for a in reversed(actions):
        kind = a["kind"]
        if kind == "file":
            if a.get("existed"):
                data = host.read(f"{state_dir}/{a['backup']}") or b""
                host.write(a["path"], data, a.get("mode") or 0o644)
            else:
                host.remove(a["path"])
            for d in a.get("made_dirs", []):
                try:
                    host.path(d).rmdir()      # only once empty: anything else in it stays
                except OSError:
                    break
        elif kind == "packages":
            if a.get("added"):
                host.uninstall(a["added"])
            if a.get("removed"):
                host.install(a["removed"])
        elif kind == "service":
            host.set_service(a["name"], a.get("enabled", False), a.get("active", False))
        elif kind == "sysctl":
            for key, value in (a.get("before") or {}).items():
                if value is not None:
                    host.run("sysctl", "-q", "-w", f"{key}={value}")
        elif kind == "symlink":
            # A link that was removed (a distribution's default site), made again.
            host.remove(a["path"])
            os.symlink(a["target"], host.path(a["path"]))
        elif kind == "run":
            # A change made by a command, put back by the one recorded with it.
            host.run(*a["undo"])
        elif kind == "reload":
            host.run("systemctl", "daemon-reload")
            if host.systemd():
                host.run("systemctl", "reload-or-restart", a["name"])
    host.run("systemctl", "daemon-reload")


def undo(host: Host, ids: Optional[List[str]] = None, say: Callable[[str], None] = print) -> List[str]:
    """Put back each module's changes, newest run first."""
    j = Journal(host)
    undone = []
    for run in reversed(j.data["runs"]):
        for module in reversed(list(run["modules"])):
            if ids and module not in ids:
                continue
            if run.get("undone", {}).get(module) or not run["modules"][module]:
                continue
            undo_actions(host, run["modules"][module])
            run.setdefault("undone", {})[module] = True
            j.save()
            undone.append(module)
            say(f"{BY_ID[module].title if module in BY_ID else module}: put back as it was.")
    if j.data.get("pending") and (not ids or set(j.data["pending"]["modules"]) <= set(ids)):
        j.data["pending"] = None
        cancel_revert(host)
        j.save()
    return undone


def confirm(host: Host) -> str:
    j = Journal(host)
    pending = j.data.get("pending")
    if not pending:
        raise HardenError("Nothing waits for confirmation.")
    # A session that cannot be told apart is never taken for a new one; only the net's
    # own revert, or `harden --undo`, ends a change made from such a session.
    if not hosted(host) and (pending["session"] == "unknown" or session_id(host) == pending["session"]):
        raise HardenError("This is the session the change was made from. Open a NEW SSH session to this server "
                          "and run `sudo mg-install harden --confirm` there: that proves you can still sign in.")
    cancel_revert(host)
    j.data["pending"] = None
    j.save()
    return ", ".join(BY_ID[m].title for m in pending["modules"])


def revert_pending(host: Host) -> List[str]:
    j = Journal(host)
    pending = j.data.get("pending")
    if not pending:
        return []
    return undo(host, pending["modules"], say=lambda s: None)


def status(host: Host) -> dict:
    j = Journal(host)
    applied = j.applied()
    return {"applied": {m: {"time": r["time"], "user": r["user"]} for m, r in applied.items()},
            "pending": j.data.get("pending")}


def main(argv: List[str]) -> int:
    ap = argparse.ArgumentParser(description="Harden this Midgard server.")
    ap.add_argument("command", choices=["plan", "apply", "undo", "confirm", "revert-pending", "status"])
    ap.add_argument("modules", nargs="*")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--install-dir", default="")
    ap.add_argument("--open-ports", default="", help="more inbound TCP ports to allow, space separated")
    ap.add_argument("--reboot-time", default="", help="HH:MM: automatic updates may reboot then")
    ap.add_argument("--root", default="/", help=argparse.SUPPRESS)
    args = ap.parse_args(argv[1:])
    host = Host(args.root)
    options = {"install_dir": args.install_dir, "open_ports": args.open_ports, "reboot_time": args.reboot_time}
    ids = args.modules or [m.id for m in MODULES]
    unknown = [m for m in ids if m not in BY_ID]
    if unknown:
        print(f"harden: unknown module(s): {', '.join(unknown)}. They are: {', '.join(BY_ID)}.", file=sys.stderr)
        return 2
    try:
        if args.command == "plan":
            result = plan(host, ids, options)
            if args.json:
                print(json.dumps(result))
            else:
                for p in result:
                    print(f"{p['title']} [{p['status']}]: {p['why']}")
                    for c in p["changes"]:
                        print(f"    {c['what']}: {str(c['before']).splitlines()[0] if c['before'] else ''} -> "
                              f"{str(c['after']).splitlines()[0] if c['after'] else ''}")
            return 0
        if args.command == "apply":
            if not args.modules:
                print("harden apply: name the modules to apply.", file=sys.stderr)
                return 2
            r = apply(host, ids, options)
            if r["pending"] and hosted(host):
                print(f"\nThe {', '.join(BY_ID[m].title for m in r['pending']['modules'])} change reverts by itself at "
                      f"{r['pending']['until']} unless you keep it:\n\n    sudo mg-install harden --confirm\n")
            elif r["pending"]:
                print(f"\nThe {', '.join(BY_ID[m].title for m in r['pending']['modules'])} change reverts by itself at "
                      f"{r['pending']['until']} unless you confirm it. Open a NEW SSH session to this server now, and "
                      "run there:\n\n    sudo mg-install harden --confirm\n")
            if args.json:
                print(json.dumps(r))
            return 0
        if args.command == "undo":
            done = undo(host, args.modules or None)
            if not done:
                print("Nothing to put back.")
            return 0
        if args.command == "confirm":
            print(f"Kept: {confirm(host)}. The scheduled revert is cancelled.")
            return 0
        if args.command == "revert-pending":
            done = revert_pending(host)
            print(f"Reverted: {', '.join(done) or 'nothing'}.")
            return 0
        s = status(host)
        print(json.dumps(s) if args.json else
              "\n".join([f"{BY_ID[m].title}: applied {v['time']} by {v['user']}" for m, v in s["applied"].items()] or ["Nothing applied."]
                        + ([f"Waiting for confirmation until {s['pending']['until']}: {', '.join(s['pending']['modules'])}"] if s["pending"] else [])))
        return 0
    except HardenError as e:
        print(f"harden: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
