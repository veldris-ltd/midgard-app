#!/usr/bin/env python3
"""The server's details and its checks, for mg-install. [RC-33] [NFR-SEC-1] [NFR-AVA-1]

    python3 -I deploy/installer/hostcheck.py [--full] [--json FILE] [--markdown FILE]

Reads the host and changes nothing: hardware, firmware, the OS and its support end,
network, people who can administer it, SSH, security modules, Docker and pending
updates. Then each check, `pass`, `warn`, `fail` or `skip`, in three groups:

- problem: something that stops Midgard running well (an unsupported OS, a failing
  disk, memory errors, clock drift, Docker listening on the network, ...);
- compromise: an indicator worth a look (system files that no longer match their
  packages, set-user-ID programs no package owns, programs running from deleted files
  or /tmp, recent changes to cron and authorized_keys, password guessing, ...). An
  indicator is not proof, and the report says so;
- baseline: whether a hardening measure is in place (SSH, firewall, updates, intrusion
  protection, kernel settings, audit, time). The installer's hardening (phase I4) sets
  these; here they are only read.

The slow checks (package integrity, the set-user-ID scan, a processor sample) run with
--full. Some reads need root; without it those checks are `skip`, and say so.

Exit status: 0 no fail, 1 a `fail`, 2 usage. Standard library only, Python 3.8+.
(docs/plans/2026-12-09-server-installer-design.md, section 3)
"""

import argparse
import datetime as dt
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Callable, Dict, List, Optional

# ---- the host ------------------------------------------------------------------------


class Host:
    """Every read of the server, so a test can give a fake one: files under `root`, and
    commands through `runner` (args -> stdout, or None when the command is missing or
    fails)."""

    def __init__(self, root: str = "/", runner: Optional[Callable[[List[str]], Optional[str]]] = None,
                 is_root: Optional[bool] = None, now: Optional[dt.date] = None):
        self.root = Path(root)
        self._runner = runner or self._run
        self.is_root = (os.geteuid() == 0) if is_root is None else is_root
        self.today = now or dt.date.today()

    @staticmethod
    def _run(args: List[str]) -> Optional[str]:
        if not shutil.which(args[0]):
            return None
        try:
            done = subprocess.run(args, capture_output=True, text=True, timeout=120,
                                  env={**os.environ, "LC_ALL": "C"})
        except (OSError, subprocess.TimeoutExpired):
            return None
        # Some tools report findings through their status (debsums -s, rpm -Va): keep
        # their output whenever there is any.
        if done.returncode != 0 and not done.stdout:
            return None
        return done.stdout

    def run(self, *args: str) -> Optional[str]:
        return self._runner(list(args))

    def path(self, p: str) -> Path:
        return self.root / p.lstrip("/")

    def read(self, p: str) -> Optional[str]:
        try:
            return self.path(p).read_text(encoding="utf-8", errors="replace")
        except OSError:
            return None

    @staticmethod
    def read_path(p: Path) -> Optional[str]:
        try:
            return p.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return None

    def exists(self, p: str) -> bool:
        return self.path(p).exists()

    def glob(self, pattern: str) -> List[Path]:
        return sorted(self.root.glob(pattern.lstrip("/")))

    def mtime_age_days(self, p: Path) -> Optional[float]:
        try:
            return (time.time() - p.stat().st_mtime) / 86400
        except OSError:
            return None


# ---- what is known about distributions -----------------------------------------------

# The distributions the installer supports, with the date their (standard) support
# ends. After that date the OS gets no security updates: a `fail`.
SUPPORTED = {
    ("ubuntu", "22.04"): "2027-06-01",
    ("ubuntu", "24.04"): "2029-06-01",
    ("debian", "12"): "2028-06-30",
    ("debian", "13"): "2030-06-30",
    ("rhel", "9"): "2032-05-31",
    ("rocky", "9"): "2032-05-31",
    ("almalinux", "9"): "2032-05-31",
}
# Midgard's own ports, on loopback.
MIDGARD_PORTS = {7710, 5173}
# Listening programs expected on a server: anything else on a non-loopback address is
# listed for a look, not failed.
EXPECTED_LISTENERS = {"sshd", "systemd-resolve", "chronyd", "docker-proxy", "containerd", "dhclient",
                      "systemd-network", "rpcbind", "avahi-daemon", "cupsd"}
# The kernel and network settings of the baseline (CIS-style), and the value each wants.
SYSCTL_BASELINE = {
    "net.ipv4.conf.all.accept_source_route": "0",
    "net.ipv4.conf.all.accept_redirects": "0",
    "net.ipv4.conf.all.send_redirects": "0",
    "net.ipv4.tcp_syncookies": "1",
    "net.ipv4.conf.all.rp_filter": "1",
    "kernel.kptr_restrict": ("1", "2"),
    "kernel.dmesg_restrict": "1",
    "fs.protected_hardlinks": "1",
    "fs.protected_symlinks": "1",
    "kernel.randomize_va_space": "2",
}
TAINT_FLAGS = {
    0: "a proprietary module was loaded",
    1: "a module was force-loaded",
    4: "a machine-check exception (hardware error) occurred",
    7: "the kernel died earlier (an oops or a BUG)",
    9: "the kernel issued a warning",
    12: "an out-of-tree module was loaded",
    13: "an unsigned module was loaded",
}


# ---- results -------------------------------------------------------------------------


class Check:
    __slots__ = ("id", "group", "title", "status", "detail", "advice")

    def __init__(self, id: str, group: str, title: str, status: str, detail: str = "", advice: str = ""):
        assert status in ("pass", "warn", "fail", "skip"), status
        assert group in ("problem", "compromise", "baseline"), group
        self.id, self.group, self.title = id, group, title
        self.status, self.detail, self.advice = status, detail, advice

    def as_dict(self) -> Dict[str, str]:
        return {k: getattr(self, k) for k in self.__slots__}


def needs_root(id: str, group: str, title: str) -> Check:
    return Check(id, group, title, "skip", "Needs root: run the check with sudo.")


# ---- information ---------------------------------------------------------------------


def os_release(h: Host) -> Dict[str, str]:
    out = {}
    for line in (h.read("/etc/os-release") or "").splitlines():
        if "=" in line:
            k, v = line.split("=", 1)
            out[k] = v.strip().strip('"')
    return out


def support_version(osr: Dict[str, str]) -> str:
    """The version support dates are kept by: the major version for the Red Hat family
    (9.4 is 9), the whole version otherwise (22.04, 12)."""
    v = osr.get("VERSION_ID", "")
    return v.split(".")[0] if osr.get("ID") in ("rhel", "rocky", "almalinux") else v


def meminfo(h: Host) -> Dict[str, int]:
    out = {}
    for line in (h.read("/proc/meminfo") or "").splitlines():
        m = re.match(r"(\w+):\s+(\d+)", line)
        if m:
            out[m.group(1)] = int(m.group(2))
    return out


def listeners(h: Host) -> List[Dict[str, str]]:
    """Listening TCP and UDP sockets: address, port, program (when ss can say)."""
    out = h.run("ss", "-H", "-tulnp") or ""
    found = []
    for line in out.splitlines():
        parts = line.split()
        if len(parts) < 5:
            continue
        local = parts[4]
        addr, _, port = local.rpartition(":")
        prog = re.search(r'users:\(\("([^"]+)"', line)
        found.append({"proto": parts[0], "address": addr.strip("[]"), "port": port,
                      "program": prog.group(1) if prog else ""})
    return found


def loopback(addr: str) -> bool:
    a = addr.split("%")[0]
    return a.startswith("127.") or a in ("::1", "localhost")


def sudo_users(h: Host) -> List[str]:
    names = set()
    for line in (h.read("/etc/group") or "").splitlines():
        parts = line.split(":")
        if len(parts) == 4 and parts[0] in ("sudo", "wheel", "admin") and parts[3]:
            names.update(parts[3].split(","))
    return sorted(names)


def uid0_accounts(h: Host) -> List[str]:
    return [line.split(":")[0] for line in (h.read("/etc/passwd") or "").splitlines()
            if line.count(":") >= 6 and line.split(":")[2] == "0"]


def sshd_settings(h: Host) -> Dict[str, str]:
    """The SSH server's effective settings (sshd -T, as root), else its config file."""
    out = h.run("sshd", "-T") if h.is_root else None
    settings: Dict[str, str] = {}
    if out:
        for line in out.splitlines():
            k, _, v = line.partition(" ")
            settings[k.lower()] = v.strip()
        return settings
    for line in (h.read("/etc/ssh/sshd_config") or "").splitlines():
        line = line.split("#", 1)[0].strip()
        if line and " " in line:
            k, v = line.split(None, 1)
            settings.setdefault(k.lower(), v.strip())
    return settings


def human_size(n: int) -> str:
    """Bytes as the largest whole unit that reads well: 512 MB, 3.2 GB, 1.1 TB."""
    for unit, size in (("TB", 10**12), ("GB", 10**9), ("MB", 10**6)):
        if n >= size:
            v = n / size
            return f"{v:.1f} {unit}" if v < 10 else f"{v:.0f} {unit}"
    return f"{n} bytes"


def info(h: Host) -> Dict[str, object]:
    osr = os_release(h)
    mem = meminfo(h)
    cpu_model = ""
    for line in (h.read("/proc/cpuinfo") or "").splitlines():
        if line.startswith("model name") or line.startswith("Model"):
            cpu_model = line.split(":", 1)[1].strip()
            break
    if not cpu_model:
        # Arm servers name the processor in lscpu, not /proc/cpuinfo.
        # lscpu may list a model per cluster, and writes "-" for one it cannot name.
        names = [n.strip() for n in re.findall(r"^\s*Model name:\s*(.+)$", h.run("lscpu") or "", re.M)]
        cpu_model = next((n for n in names if n and n != "-"), "")
    cores = len([l for l in (h.read("/proc/cpuinfo") or "").splitlines() if l.startswith("processor")])
    disks = []
    lsblk = h.run("lsblk", "-J", "-b", "-d", "-o", "NAME,SIZE,MODEL,ROTA,TYPE")
    if lsblk:
        try:
            for d in json.loads(lsblk).get("blockdevices", []):
                if d.get("type") == "disk":
                    disks.append({"name": d.get("name"), "size": human_size(int(d.get("size") or 0)),
                                  "model": (d.get("model") or "").strip(),
                                  "kind": "HDD" if str(d.get("rota")) in ("1", "True", "true") else "SSD"})
        except (ValueError, TypeError):
            pass
    mdstat = h.read("/proc/mdstat") or ""
    gpu = ""
    lspci = h.run("lspci") or ""
    for line in lspci.splitlines():
        if re.search(r"VGA|3D controller", line):
            gpu = line.split(": ", 1)[-1]
            break
    sb = h.run("mokutil", "--sb-state") or ""
    apparmor = (h.read("/sys/module/apparmor/parameters/enabled") or "").strip()
    selinux = (h.run("getenforce") or "").strip()
    docker = h.run("docker", "version", "--format", "{{.Server.Version}}")
    uptime = (h.read("/proc/uptime") or "0").split()[0]
    return {
        "hostname": (h.read("/etc/hostname") or "").strip(),
        "os": osr.get("PRETTY_NAME", "unknown"),
        "os_id": osr.get("ID", ""),
        "os_version": osr.get("VERSION_ID", ""),
        "os_support_ends": SUPPORTED.get((osr.get("ID", ""), support_version(osr)), ""),
        "kernel": (h.read("/proc/sys/kernel/osrelease") or "").strip(),
        "architecture": (h.run("uname", "-m") or "").strip(),
        "virtualisation": (h.run("systemd-detect-virt") or "none").strip(),
        "uptime_days": round(float(uptime) / 86400, 1),
        "processor": cpu_model,
        "cores": cores,
        "memory_gb": round(mem.get("MemTotal", 0) / 1048576, 1),
        "memory_ecc": h.exists("/sys/devices/system/edac/mc/mc0"),
        "disks": disks,
        "raid": [l.split()[0] for l in mdstat.splitlines() if l.startswith("md")],
        "gpu": gpu,
        "tpm": h.exists("/sys/class/tpm/tpm0"),
        "firmware": "UEFI" if h.exists("/sys/firmware/efi") else "BIOS",
        "secure_boot": "enabled" if "enabled" in sb else ("disabled" if "disabled" in sb else "unknown"),
        "security_module": ("AppArmor" if apparmor == "Y" else "") or (f"SELinux ({selinux})" if selinux else "none"),
        "docker": (docker or "").strip() or "not installed",
        "listening": listeners(h),
        "sudo_users": sudo_users(h),
        "uid0_accounts": uid0_accounts(h),
        "ssh": {k: v for k, v in sshd_settings(h).items()
                if k in ("port", "permitrootlogin", "passwordauthentication", "pubkeyauthentication",
                         "kbdinteractiveauthentication", "x11forwarding", "maxauthtries")},
    }


# ---- checks: problems ----------------------------------------------------------------


def check_os(h: Host, i: Dict) -> Check:
    t = "The operating system is supported and still gets security updates"
    ends = i["os_support_ends"]
    if not ends:
        return Check("os-supported", "problem", t, "warn", f"{i['os']} is not one Midgard is tested on.",
                     "Use Ubuntu 22.04 or 24.04, Debian 12 or 13, or RHEL, Rocky or AlmaLinux 9.")
    end = dt.date.fromisoformat(ends)
    if end < h.today:
        return Check("os-supported", "problem", t, "fail", f"{i['os']}'s support ended on {ends}.",
                     "Upgrade to a supported release before installing.")
    if (end - h.today).days < 180:
        return Check("os-supported", "problem", t, "warn", f"{i['os']}'s support ends on {ends}.",
                     "Plan the upgrade to the next release.")
    return Check("os-supported", "problem", t, "pass", f"{i['os']}, supported until {ends}.")


def check_memory(h: Host, i: Dict) -> Check:
    t = "There is enough memory"
    gb = i["memory_gb"]
    if gb < 7.5:
        return Check("memory", "problem", t, "fail", f"{gb} GB.", "Midgard needs 8 GB at least (16 GB with the AI model).")
    return Check("memory", "problem", t, "pass", f"{gb} GB.")


def check_disk_health(h: Host, i: Dict) -> Check:
    t = "The disks report themselves healthy"
    if not h.is_root:
        return needs_root("disk-health", "problem", t)
    if h.run("smartctl", "--version") is None:
        return Check("disk-health", "problem", t, "skip", "smartctl is not installed.",
                     "Install smartmontools to have the disks' health checked.")
    bad = []
    for d in i["disks"]:
        out = h.run("smartctl", "-H", f"/dev/{d['name']}") or ""
        if re.search(r"FAILED|FAILING", out):
            bad.append(d["name"])
    if bad:
        return Check("disk-health", "problem", t, "fail", "Failing: " + ", ".join(bad) + ".",
                     "Replace the disk before putting data on this server.")
    return Check("disk-health", "problem", t, "pass", f"{len(i['disks'])} disk(s) checked.")


def check_memory_errors(h: Host, i: Dict) -> Check:
    t = "No memory errors are recorded"
    mcs = h.glob("/sys/devices/system/edac/mc/mc*")
    if not mcs:
        return Check("memory-errors", "problem", t, "skip", "This server reports no ECC memory counters.")
    def count(p: Path) -> int:
        raw = (h.read_path(p) or "0").strip()
        return int(raw) if raw.isdigit() else 0

    ce = sum(count(m / "ce_count") for m in mcs)
    ue = sum(count(m / "ue_count") for m in mcs)
    if ue:
        return Check("memory-errors", "problem", t, "fail", f"{ue} uncorrectable memory error(s).",
                     "Have the memory replaced: uncorrectable errors corrupt data.")
    if ce > 100:
        return Check("memory-errors", "problem", t, "warn", f"{ce} corrected memory errors.",
                     "Ask the host to check the memory: a module may be failing.")
    return Check("memory-errors", "problem", t, "pass", f"{ce} corrected, none uncorrectable.")


def check_tainted(h: Host, i: Dict) -> Check:
    t = "The kernel is untainted"
    raw = (h.read("/proc/sys/kernel/tainted") or "0").strip()
    value = int(raw) if raw.isdigit() else 0
    if value == 0:
        return Check("kernel-taint", "problem", t, "pass")
    reasons = [why for bit, why in TAINT_FLAGS.items() if value & (1 << bit)]
    serious = value & ((1 << 4) | (1 << 7))
    return Check("kernel-taint", "problem", t, "fail" if serious else "warn",
                 f"Tainted ({value}): " + ("; ".join(reasons) or "see /proc/sys/kernel/tainted") + ".",
                 "A hardware error or an earlier crash needs a look before installing." if serious
                 else "Usually a vendor driver (a GPU's, say): check it is one you expect.")


def check_clock(h: Host, i: Dict) -> Check:
    t = "The clock is synchronised"
    out = h.run("timedatectl", "show", "-p", "NTPSynchronized", "--value")
    if out is None:
        return Check("clock", "problem", t, "skip", "timedatectl is not available.")
    if out.strip() == "yes":
        return Check("clock", "problem", t, "pass")
    return Check("clock", "problem", t, "fail", "The clock is not synchronised.",
                 "Midgard's signatures and second factors need the right time: enable chrony or systemd-timesyncd.")


def check_security_updates(h: Host, i: Dict) -> Check:
    t = "No security updates are waiting"
    if i["os_id"] in ("ubuntu", "debian"):
        out = h.run("apt-get", "-s", "-o", "Debug::NoLocking=1", "upgrade")
        if out is None:
            return Check("security-updates", "problem", t, "skip", "apt-get did not answer.")
        n = len([l for l in out.splitlines() if l.startswith("Inst ") and re.search(r"security", l, re.I)])
    elif i["os_id"] in ("rhel", "rocky", "almalinux", "fedora"):
        out = h.run("dnf", "-q", "updateinfo", "list", "--security")
        if out is None:
            return Check("security-updates", "problem", t, "skip", "dnf did not answer.")
        n = len([l for l in out.splitlines() if l.strip()])
    else:
        return Check("security-updates", "problem", t, "skip", "Not known for this distribution.")
    if n:
        return Check("security-updates", "problem", t, "warn", f"{n} security update(s) waiting.",
                     "Apply them first (the installer's OS updates module does, phase I4).")
    return Check("security-updates", "problem", t, "pass")


def check_docker_tcp(h: Host, i: Dict) -> Check:
    t = "Docker does not listen on the network"
    exposed = [l for l in i["listening"] if l["port"] in ("2375", "2376") and not loopback(l["address"])]
    daemon = h.read("/etc/docker/daemon.json") or ""
    if exposed or re.search(r'"tcp://', daemon):
        return Check("docker-tcp", "problem", t, "fail", "Docker's API is reachable over the network.",
                     "Anyone who reaches it controls the server: remove the tcp:// host from Docker's settings.")
    return Check("docker-tcp", "problem", t, "pass")


def check_ports(h: Host, i: Dict) -> Check:
    t = "Midgard's ports are free"
    taken = sorted({int(l["port"]) for l in i["listening"]
                    if l["port"].isdigit() and int(l["port"]) in MIDGARD_PORTS and l["program"] != "docker-proxy"})
    if taken:
        return Check("ports", "problem", t, "fail", "In use by something else: " + ", ".join(map(str, taken)) + ".",
                     "Stop what uses them, or install Midgard on another server.")
    return Check("ports", "problem", t, "pass")


# ---- checks: signs of compromise -----------------------------------------------------


def check_package_integrity(h: Host, i: Dict, full: bool) -> Check:
    t = "System files match their packages"
    if not full:
        return Check("package-integrity", "compromise", t, "skip", "A slow check: run with --full (or --report).")
    if not h.is_root:
        return needs_root("package-integrity", "compromise", t)
    if i["os_id"] in ("ubuntu", "debian"):
        out = h.run("debsums", "-s", "-c")
        if out is None and h.run("debsums", "--version") is None:
            return Check("package-integrity", "compromise", t, "skip", "debsums is not installed.",
                         "Install debsums to have system files checked against their packages.")
        changed = [l for l in (out or "").splitlines() if l.startswith("/") and not l.startswith("/etc/")]
    else:
        out = h.run("rpm", "-Va", "--nomtime", "--nouser", "--nogroup", "--nomode", "--nordev", "--nolinkto")
        if out is None:
            return Check("package-integrity", "compromise", t, "skip", "rpm did not answer.")
        # A changed digest (5) outside configuration files (c).
        changed = [l.split()[-1] for l in out.splitlines() if len(l) > 2 and l[2] == "5" and " c " not in l]
    if changed:
        return Check("package-integrity", "compromise", t, "fail",
                     f"{len(changed)} system file(s) differ from their packages: " + ", ".join(changed[:8])
                     + (" …" if len(changed) > 8 else "") + ".",
                     "An indicator, not proof: a reinstall of the package, or tampering. Find out which before installing.")
    return Check("package-integrity", "compromise", t, "pass")


def check_unowned_setuid(h: Host, i: Dict, full: bool) -> Check:
    t = "Every set-user-ID program belongs to a package"
    if not full:
        return Check("setuid", "compromise", t, "skip", "A slow check: run with --full (or --report).")
    if not h.is_root:
        return needs_root("setuid", "compromise", t)
    out = h.run("find", "/usr", "/bin", "/sbin", "/opt", "/var", "/tmp", "/home", "/root", "-xdev", "-type", "f",
                "-perm", "-4000") or ""
    # Container storage holds images' own files, which the host's packages do not own.
    files = [l for l in out.splitlines() if l.startswith("/") and not CONTAINER_STORAGE.match(l)]
    owner = ("dpkg", "-S") if i["os_id"] in ("ubuntu", "debian") else ("rpm", "-qf")
    unowned = [f for f in files if not any(h.run(*owner, alt) is not None for alt in merged_usr_paths(f))]
    if unowned:
        return Check("setuid", "compromise", t, "fail",
                     "Not from any package: " + ", ".join(unowned[:8]) + (" …" if len(unowned) > 8 else "") + ".",
                     "An indicator, not proof: a set-user-ID program nobody installed through a package can give root.")
    return Check("setuid", "compromise", t, "pass", f"{len(files)} found, all from packages.")


# Container engines' storage: images' files live here, owned by no host package.
CONTAINER_STORAGE = re.compile(r"^/var/lib/(docker|containerd|containers|lxd|lxc|incus|snapd/snap)/")


def merged_usr_paths(path: str) -> List[str]:
    """A file and its other name on a merged-/usr system (Ubuntu 24.04, Debian 12 and
    later), where /bin is /usr/bin but the package database may record either."""
    alts = [path]
    for short, long in (("/bin/", "/usr/bin/"), ("/sbin/", "/usr/sbin/"), ("/lib/", "/usr/lib/")):
        if path.startswith(long):
            alts.append(short + path[len(long):])
        elif path.startswith(short):
            alts.append(long + path[len(short):])
    return alts


def check_running_from_odd_places(h: Host, i: Dict) -> Check:
    t = "No program runs from a deleted file or a temporary folder"
    if not h.is_root:
        return needs_root("odd-processes", "compromise", t)
    odd = []
    for exe in h.glob("/proc/[0-9]*/exe"):
        try:
            target = os.readlink(exe)
        except OSError:
            continue
        if target.endswith(" (deleted)") or re.match(r"^/(tmp|dev/shm|var/tmp)/", target):
            pid = exe.parent.name
            odd.append(f"{target} (process {pid})")
    # A package upgrade leaves running programs on their deleted old files: name them
    # as such, but only a temporary folder is a failure.
    temp = [o for o in odd if re.match(r"^/(tmp|dev/shm|var/tmp)/", o)]
    if temp:
        return Check("odd-processes", "compromise", t, "fail", "Running from a temporary folder: " + ", ".join(temp[:6]) + ".",
                     "An indicator, not proof: malware often runs from /tmp or /dev/shm. Find out what it is.")
    if odd:
        return Check("odd-processes", "compromise", t, "warn", "Running from deleted files: " + ", ".join(odd[:6]) + ".",
                     "Usually a program updated while it ran: restarting it (or the server) clears this.")
    return Check("odd-processes", "compromise", t, "pass")


def check_listeners(h: Host, i: Dict) -> Check:
    t = "Only expected programs listen on the network"
    odd = sorted({f"{l['program'] or '?'} on {l['address']}:{l['port']}" for l in i["listening"]
                  if not loopback(l["address"]) and l["program"] not in EXPECTED_LISTENERS})
    if odd:
        return Check("listeners", "compromise", t, "warn", "Also listening: " + ", ".join(odd[:10]) + ".",
                     "Check each is something you run on purpose; the firewall (phase I4) closes the rest.")
    return Check("listeners", "compromise", t, "pass")


def check_modules(h: Host, i: Dict) -> Check:
    t = "Kernel modules come from the kernel's own tree"
    odd = [line.split()[0] for line in (h.read("/proc/modules") or "").splitlines()
           if re.search(r"\((?=[A-Z]*[OE])[A-Z]+\)", line)]
    if odd:
        return Check("kernel-modules", "compromise", t, "warn", "Out-of-tree or unsigned: " + ", ".join(odd[:10]) + ".",
                     "Usually a vendor driver (NVIDIA, a backup agent): check each is one you installed.")
    return Check("kernel-modules", "compromise", t, "pass")


def recent_files(h: Host, patterns: List[str], days: float) -> List[str]:
    found = []
    for pat in patterns:
        for p in h.glob(pat):
            age = h.mtime_age_days(p)
            if p.is_file() and age is not None and age < days:
                found.append("/" + str(p.relative_to(h.root)).replace("\\", "/"))
    return sorted(set(found))


def check_recent_cron(h: Host, i: Dict) -> Check:
    t = "Scheduled jobs have not changed in the last week"
    changed = recent_files(h, ["/etc/crontab", "/etc/cron.d/*", "/etc/cron.hourly/*", "/etc/cron.daily/*",
                               "/var/spool/cron/*", "/var/spool/cron/crontabs/*"], 7)
    if changed:
        return Check("recent-cron", "compromise", t, "warn", "Changed: " + ", ".join(changed[:8]) + ".",
                     "Check each change is one you or a package made.")
    return Check("recent-cron", "compromise", t, "pass")


def check_recent_keys(h: Host, i: Dict) -> Check:
    t = "SSH keys of administrators have not changed in the last week"
    if not h.is_root:
        return needs_root("recent-keys", "compromise", t)
    changed = recent_files(h, ["/root/.ssh/authorized_keys", "/home/*/.ssh/authorized_keys"], 7)
    if changed:
        return Check("recent-keys", "compromise", t, "warn", "Changed: " + ", ".join(changed) + ".",
                     "Check every key in them is one you added.")
    return Check("recent-keys", "compromise", t, "pass")


def check_failed_logins(h: Host, i: Dict) -> Check:
    t = "No sustained password guessing against SSH"
    if not h.is_root:
        return needs_root("failed-logins", "compromise", t)
    out = h.run("journalctl", "-q", "--no-pager", "--since", "-24h", "_COMM=sshd")
    if out is None:
        out = (h.read("/var/log/auth.log") or "") + (h.read("/var/log/secure") or "")
    n = len(re.findall(r"Failed password|Invalid user|authentication failure", out))
    if n > 200:
        return Check("failed-logins", "compromise", t, "warn", f"{n} failed SSH sign-ins in the last day.",
                     "Turn password sign-in off and add intrusion protection (phase I4).")
    return Check("failed-logins", "compromise", t, "pass", f"{n} failed SSH sign-ins in the last day.")


def check_uid0(h: Host, i: Dict) -> Check:
    t = "Only root has user ID 0"
    others = [a for a in i["uid0_accounts"] if a != "root"]
    if others:
        return Check("uid0", "compromise", t, "fail", "Also user ID 0: " + ", ".join(others) + ".",
                     "An account with user ID 0 is root under another name: remove it unless you made it.")
    return Check("uid0", "compromise", t, "pass")


def check_cpu_hogs(h: Host, i: Dict, full: bool) -> Check:
    t = "No unknown program holds the processor"
    if not full:
        return Check("cpu-hogs", "compromise", t, "skip", "A slow check: run with --full (or --report).")

    def ticks() -> Dict[str, int]:
        out = {}
        for stat in h.glob("/proc/[0-9]*/stat"):
            try:
                text = Host.read_path(stat) or ""
                name = text[text.index("(") + 1:text.rindex(")")]
                fields = text[text.rindex(")") + 2:].split()
                out[f"{name} ({stat.parent.name})"] = int(fields[11]) + int(fields[12])
            except (OSError, ValueError, IndexError):
                continue
        return out

    first = ticks()
    time.sleep(3)
    second = ticks()
    hz = os.sysconf("SC_CLK_TCK") if hasattr(os, "sysconf") else 100
    hogs = [k for k, v in second.items() if k in first and (v - first[k]) / hz / 3 > 0.8]
    known = re.compile(r"^(dockerd|containerd|qemu|mimir|llama|python|node|cargo|rustc|cc1|apt|dnf|kworker)", re.I)
    unknown = [k for k in hogs if not known.match(k)]
    if unknown:
        return Check("cpu-hogs", "compromise", t, "warn", "Using most of a core: " + ", ".join(unknown[:6]) + ".",
                     "An indicator, not proof: a coin miner looks like this. Check what each is.")
    return Check("cpu-hogs", "compromise", t, "pass")


# ---- checks: the hardening baseline --------------------------------------------------


def check_ssh(h: Host, i: Dict) -> List[Check]:
    s = i["ssh"]
    if not s:
        return [Check("ssh-settings", "baseline", "SSH is set up as the baseline wants", "skip",
                      "No SSH server settings found.")]
    out = []
    pw = s.get("passwordauthentication", "yes").lower()
    out.append(Check("ssh-passwords", "baseline", "SSH refuses passwords", "pass" if pw == "no" else "warn",
                     f"PasswordAuthentication {pw}.", "" if pw == "no" else "Use keys only (phase I4 sets it)."))
    root = s.get("permitrootlogin", "prohibit-password").lower()
    ok = root in ("no",)
    out.append(Check("ssh-root", "baseline", "SSH refuses root", "pass" if ok else "warn",
                     f"PermitRootLogin {root}.", "" if ok else "Sign in as yourself and use sudo (phase I4 sets it)."))
    return out


def check_firewall(h: Host, i: Dict) -> Check:
    t = "A host firewall is on"
    if not h.is_root:
        return needs_root("firewall", "baseline", t)
    ufw = h.run("ufw", "status") or ""
    firewalld = (h.run("firewall-cmd", "--state") or "").strip()
    nft = h.run("nft", "list", "ruleset") or ""
    if "Status: active" in ufw or firewalld == "running":
        return Check("firewall", "baseline", t, "pass", "ufw" if "active" in ufw else "firewalld")
    if re.search(r"hook input .*policy drop", nft):
        return Check("firewall", "baseline", t, "pass", "nftables, default-deny inbound.")
    return Check("firewall", "baseline", t, "warn", "No default-deny inbound firewall.",
                 "Phase I4's firewall module adds one, allowing SSH only.")


def unit_active(h: Host, *units: str) -> Optional[str]:
    for u in units:
        if (h.run("systemctl", "is-active", u) or "").strip() == "active":
            return u
        if (h.run("systemctl", "is-enabled", u) or "").strip() == "enabled" and u.endswith(".timer"):
            return u
    return None


def check_auto_updates(h: Host, i: Dict) -> Check:
    t = "Security updates install themselves"
    u = unit_active(h, "unattended-upgrades", "dnf-automatic-install.timer", "dnf-automatic.timer")
    if u:
        return Check("auto-updates", "baseline", t, "pass", u)
    return Check("auto-updates", "baseline", t, "warn", "No automatic updates.",
                 "Phase I4's updates module turns them on.")


def check_intrusion(h: Host, i: Dict) -> Check:
    t = "Password guessing is blocked"
    u = unit_active(h, "sshguard", "fail2ban")
    if u:
        return Check("intrusion", "baseline", t, "pass", u)
    return Check("intrusion", "baseline", t, "warn", "Neither sshguard nor fail2ban runs.",
                 "Phase I4's intrusion module adds one.")


def check_sysctl(h: Host, i: Dict) -> Check:
    t = "Kernel and network settings meet the baseline"
    off = []
    for key, want in SYSCTL_BASELINE.items():
        have = (h.read("/proc/sys/" + key.replace(".", "/")) or "").strip()
        wants = want if isinstance(want, tuple) else (want,)
        if have and have not in wants:
            off.append(f"{key} = {have} (wants {' or '.join(wants)})")
    if off:
        return Check("sysctl", "baseline", t, "warn", "; ".join(off) + ".", "Phase I4's kernel module sets them.")
    return Check("sysctl", "baseline", t, "pass")


def check_auditd(h: Host, i: Dict) -> Check:
    t = "The audit daemon runs"
    if unit_active(h, "auditd"):
        return Check("auditd", "baseline", t, "pass")
    return Check("auditd", "baseline", t, "warn", "auditd is not running.", "Phase I4's audit module adds it, with rules for Midgard.")


def check_security_module(h: Host, i: Dict) -> Check:
    t = "A security module confines programs"
    sm = i["security_module"]
    if sm.startswith("AppArmor") or sm == "SELinux (Enforcing)":
        return Check("security-module", "baseline", t, "pass", sm)
    return Check("security-module", "baseline", t, "warn", f"{sm}.",
                 "Keep AppArmor on (Debian and Ubuntu) or SELinux enforcing (Red Hat family).")


# ---- the run -------------------------------------------------------------------------


def run_checks(h: Host, full: bool = False) -> Dict[str, object]:
    i = info(h)
    checks: List[Check] = [
        check_os(h, i), check_memory(h, i), check_disk_health(h, i), check_memory_errors(h, i),
        check_tainted(h, i), check_clock(h, i), check_security_updates(h, i), check_docker_tcp(h, i),
        check_ports(h, i),
        check_package_integrity(h, i, full), check_unowned_setuid(h, i, full), check_running_from_odd_places(h, i),
        check_listeners(h, i), check_modules(h, i), check_recent_cron(h, i), check_recent_keys(h, i),
        check_failed_logins(h, i), check_uid0(h, i), check_cpu_hogs(h, i, full),
        *check_ssh(h, i), check_firewall(h, i), check_auto_updates(h, i), check_intrusion(h, i),
        check_sysctl(h, i), check_auditd(h, i), check_security_module(h, i),
    ]
    counts = {s: sum(1 for c in checks if c.status == s) for s in ("pass", "warn", "fail", "skip")}
    return {
        "version": 1,
        "generated": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "full": full,
        "as_root": h.is_root,
        "info": i,
        "checks": [c.as_dict() for c in checks],
        "counts": counts,
        "compromise_failed": any(c.group == "compromise" and c.status == "fail" for c in checks),
    }


GROUP_TITLES = {"problem": "Problems", "compromise": "Signs of compromise", "baseline": "Hardening baseline"}
MARK = {"pass": "✓", "warn": "!", "fail": "✗", "skip": "–"}


def markdown(r: Dict) -> str:
    i = r["info"]
    lines = [f"# Host report: {i['hostname'] or 'this server'}", "",
             f"Made by mg-install's host check on {r['generated']}"
             + (", with the slow checks" if r["full"] else "") + (", as root." if r["as_root"] else ", without root: some checks were skipped."),
             "It reads the server and changes nothing.", "",
             "## The server", "", "| | |", "|---|---|"]
    rows = [
        ("Operating system", f"{i['os']} (support ends {i['os_support_ends'] or 'unknown'})"),
        ("Kernel", f"{i['kernel']} ({i['architecture']})"),
        ("Virtualisation", i["virtualisation"]),
        ("Processor", f"{i['processor'] or 'unknown model'}, {i['cores']} logical cores"),
        ("Memory", f"{i['memory_gb']} GB" + (", ECC" if i["memory_ecc"] else "")),
        ("Disks", "; ".join(f"{d['name']} {d['size']} {d['kind']} {d['model']}".strip() for d in i["disks"]) or "unknown"),
        ("RAID", ", ".join(i["raid"]) or "none"),
        ("GPU", i["gpu"] or "none"),
        ("TPM", "present" if i["tpm"] else "none"),
        ("Firmware", f"{i['firmware']}, Secure Boot {i['secure_boot']}"),
        ("Security module", i["security_module"]),
        ("Docker", i["docker"]),
        ("Uptime", f"{i['uptime_days']} days"),
        ("Administrators (sudo)", ", ".join(i["sudo_users"]) or "none"),
        ("SSH", ", ".join(f"{k} {v}" for k, v in sorted(i["ssh"].items())) or "unknown"),
        ("Listening on the network", ", ".join(sorted({f"{l['program'] or '?'} {l['address']}:{l['port']}"
                                                      for l in i["listening"] if not loopback(l["address"])})) or "nothing"),
    ]
    lines += [f"| {k} | {v} |" for k, v in rows]
    c = r["counts"]
    lines += ["", f"## Checks: {c['pass']} passed, {c['warn']} to look at, {c['fail']} failed, {c['skip']} skipped", ""]
    if r["compromise_failed"]:
        lines += ["> **A sign of compromise failed.** An indicator is not proof, but look into it before "
                  "installing: the installer asks you to confirm you have.", ""]
    for group, title in GROUP_TITLES.items():
        lines += [f"### {title}", ""]
        for ch in r["checks"]:
            if ch["group"] != group:
                continue
            lines.append(f"- {MARK[ch['status']]} **{ch['title']}**" + (f": {ch['detail']}" if ch["detail"] else ""))
            if ch["advice"] and ch["status"] in ("warn", "fail", "skip"):
                lines.append(f"  - {ch['advice']}")
        lines.append("")
    return "\n".join(lines)


def terminal(r: Dict, colour: bool) -> str:
    paint = {"pass": "\033[32m", "warn": "\033[33m", "fail": "\033[31m", "skip": "\033[90m"} if colour else {}
    reset = "\033[0m" if colour else ""
    out = []
    for group, title in GROUP_TITLES.items():
        out.append(f"  {title}")
        for ch in r["checks"]:
            if ch["group"] == group:
                out.append(f"    {paint.get(ch['status'], '')}{MARK[ch['status']]}{reset} {ch['title']}"
                           + (f": {ch['detail']}" if ch["detail"] and ch["status"] != "pass" else ""))
    c = r["counts"]
    out.append(f"\n  {c['pass']} passed, {c['warn']} to look at, {c['fail']} failed, {c['skip']} skipped.")
    return "\n".join(out)


def main(argv: List[str]) -> int:
    ap = argparse.ArgumentParser(description="The server's details and its checks, for mg-install. Changes nothing.")
    ap.add_argument("--full", action="store_true", help="also the slow checks")
    ap.add_argument("--json", metavar="FILE", help="write the report as JSON")
    ap.add_argument("--markdown", metavar="FILE", help="write the report as Markdown")
    ap.add_argument("--quiet", action="store_true", help="no summary on standard output")
    args = ap.parse_args(argv)
    r = run_checks(Host(), full=args.full)
    for path, text in ((args.json, json.dumps(r, indent=2)), (args.markdown, markdown(r))):
        if path:
            # Readable by root only: the report names accounts, ports and keys' files.
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                f.write(text + "\n")
    if not args.quiet:
        print(terminal(r, sys.stdout.isatty()))
    return 1 if r["counts"]["fail"] else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
