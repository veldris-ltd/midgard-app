"""Tests for hostcheck.py: each check against a fake host (a folder of /proc, /etc and
/sys files, and a table of command outputs), driven to pass, warn and fail.

    python3 -I deploy/installer/test_hostcheck.py

Standard library only. [RC-33] [NFR-SEC-1]
"""

import datetime as dt
import importlib.util
import json
import os
import tempfile
import unittest
from pathlib import Path

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("hostcheck", os.path.join(HERE, "hostcheck.py"))
hc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(hc)

UBUNTU = 'ID=ubuntu\nVERSION_ID="24.04"\nPRETTY_NAME="Ubuntu 24.04.1 LTS"\n'
SSHD_GOOD = "port 22\npermitrootlogin no\npasswordauthentication no\npubkeyauthentication yes\n"
GOOD_SYSCTL = {k: (v[0] if isinstance(v, tuple) else v) for k, v in hc.SYSCTL_BASELINE.items()}


class FakeHost:
    """A host to change one thing at a time on."""

    def __init__(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        self.commands = {
            ("uname", "-m"): "x86_64\n",
            ("systemd-detect-virt",): "kvm\n",
            ("timedatectl", "show", "-p", "NTPSynchronized", "--value"): "yes\n",
            ("ss", "-H", "-tulnp"): 'tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=1,fd=3))\n'
                                    'tcp LISTEN 0 128 127.0.0.1:7710 0.0.0.0:* users:(("docker-proxy",pid=9,fd=4))\n',
            ("sshd", "-T"): SSHD_GOOD,
            ("apt-get", "-s", "-o", "Debug::NoLocking=1", "upgrade"): "Reading package lists...\n",
            ("ufw", "status"): "Status: active\n",
            ("systemctl", "is-active", "unattended-upgrades"): "active\n",
            ("systemctl", "is-active", "sshguard"): "active\n",
            ("systemctl", "is-active", "auditd"): "active\n",
        }
        self.write("/etc/os-release", UBUNTU)
        self.write("/etc/hostname", "test-server\n")
        self.write("/proc/meminfo", "MemTotal:       33554432 kB\n")
        self.write("/proc/cpuinfo", "processor\t: 0\nmodel name\t: Test CPU\nprocessor\t: 1\n")
        self.write("/proc/sys/kernel/tainted", "0\n")
        self.write("/proc/sys/kernel/osrelease", "6.8.0-test\n")
        self.write("/proc/uptime", "86400.0 1.0\n")
        self.write("/proc/modules", "ext4 1 0 - Live 0x0\n")
        self.write("/etc/passwd", "root:x:0:0:root:/root:/bin/bash\nme:x:1000:1000::/home/me:/bin/bash\n")
        self.write("/etc/group", "sudo:x:27:me\n")
        self.write("/sys/module/apparmor/parameters/enabled", "Y\n")
        for k, v in GOOD_SYSCTL.items():
            self.write("/proc/sys/" + k.replace(".", "/"), v + "\n")

    def write(self, path, text, age_days=30):
        p = self.root / path.lstrip("/")
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
        t = dt.datetime.now().timestamp() - age_days * 86400
        os.utime(p, (t, t))
        return p

    def host(self, is_root=True, today=dt.date(2026, 12, 9)):
        return hc.Host(str(self.root), runner=lambda args: self.commands.get(tuple(args)), is_root=is_root, now=today)

    def report(self, **kw):
        full = kw.pop("full", False)
        return hc.run_checks(self.host(**kw), full=full)

    def close(self):
        self.dir.cleanup()


def status(report, cid):
    return next(c["status"] for c in report["checks"] if c["id"] == cid)


class Healthy(unittest.TestCase):
    def setUp(self):
        self.f = FakeHost()

    def tearDown(self):
        self.f.close()

    def test_a_clean_supported_server_has_no_failure(self):
        r = self.f.report()
        failed = [c for c in r["checks"] if c["status"] == "fail"]
        self.assertEqual(failed, [], failed)
        self.assertFalse(r["compromise_failed"])
        self.assertEqual(r["info"]["os_support_ends"], "2029-06-01")
        self.assertEqual(r["info"]["cores"], 2)
        self.assertEqual(r["info"]["memory_gb"], 32.0)
        for cid in ("os-supported", "memory", "docker-tcp", "ports", "uid0", "ssh-passwords", "ssh-root",
                    "firewall", "auto-updates", "intrusion", "sysctl", "auditd", "security-module"):
            self.assertEqual(status(r, cid), "pass", cid)

    def test_an_arm_processor_is_named_and_disks_have_readable_sizes(self):
        self.f.write("/proc/cpuinfo", "processor\t: 0\nCPU implementer\t: 0x41\n")
        self.f.commands[("lscpu",)] = "Architecture: aarch64\nModel name: Neoverse-N1\n"
        self.f.commands[("lsblk", "-J", "-b", "-d", "-o", "NAME,SIZE,MODEL,ROTA,TYPE")] = json.dumps(
            {"blockdevices": [{"name": "nvme0n1", "size": 960197124096, "model": "Test", "rota": False, "type": "disk"},
                              {"name": "sda", "size": 536870912, "model": "", "rota": True, "type": "disk"}]})
        i = self.f.report()["info"]
        self.assertEqual(i["processor"], "Neoverse-N1")
        self.assertEqual([d["size"] for d in i["disks"]], ["960 GB", "537 MB"])
        self.assertEqual(i["disks"][0]["kind"], "SSD")

    def test_the_report_is_json_and_markdown(self):
        r = self.f.report()
        json.dumps(r)
        md = hc.markdown(r)
        for heading in ("## The server", "### Problems", "### Signs of compromise", "### Hardening baseline"):
            self.assertIn(heading, md)

    def test_slow_checks_wait_for_full_and_root_checks_for_root(self):
        r = self.f.report()
        self.assertEqual(status(r, "package-integrity"), "skip")
        r = self.f.report(is_root=False, full=True)
        self.assertEqual(status(r, "package-integrity"), "skip")
        self.assertIn("root", next(c["detail"] for c in r["checks"] if c["id"] == "firewall"))


class Problems(unittest.TestCase):
    def setUp(self):
        self.f = FakeHost()

    def tearDown(self):
        self.f.close()

    def test_an_os_past_its_support_end_fails_and_an_unknown_one_warns(self):
        self.f.write("/etc/os-release", 'ID=ubuntu\nVERSION_ID="22.04"\nPRETTY_NAME="Ubuntu 22.04"\n')
        self.assertEqual(status(self.f.report(today=dt.date(2027, 7, 1)), "os-supported"), "fail")
        self.assertEqual(status(self.f.report(today=dt.date(2027, 3, 1)), "os-supported"), "warn")
        self.f.write("/etc/os-release", 'ID=gentoo\nVERSION_ID="2.15"\nPRETTY_NAME="Gentoo"\n')
        self.assertEqual(status(self.f.report(), "os-supported"), "warn")

    def test_rocky_minor_releases_count_as_their_major(self):
        self.f.write("/etc/os-release", 'ID=rocky\nVERSION_ID="9.4"\nPRETTY_NAME="Rocky Linux 9.4"\n')
        self.assertEqual(self.f.report()["info"]["os_support_ends"], "2032-05-31")

    def test_too_little_memory_fails(self):
        self.f.write("/proc/meminfo", "MemTotal:        4194304 kB\n")
        self.assertEqual(status(self.f.report(), "memory"), "fail")

    def test_a_hardware_error_taint_fails_and_a_vendor_driver_warns(self):
        self.f.write("/proc/sys/kernel/tainted", str(1 << 4) + "\n")
        self.assertEqual(status(self.f.report(), "kernel-taint"), "fail")
        self.f.write("/proc/sys/kernel/tainted", "1\n")
        self.assertEqual(status(self.f.report(), "kernel-taint"), "warn")

    def test_an_unsynchronised_clock_fails(self):
        self.f.commands[("timedatectl", "show", "-p", "NTPSynchronized", "--value")] = "no\n"
        self.assertEqual(status(self.f.report(), "clock"), "fail")

    def test_uncorrectable_memory_errors_fail(self):
        self.f.write("/sys/devices/system/edac/mc/mc0/ce_count", "3\n")
        self.f.write("/sys/devices/system/edac/mc/mc0/ue_count", "1\n")
        self.assertEqual(status(self.f.report(), "memory-errors"), "fail")

    def test_docker_on_the_network_fails(self):
        self.f.write("/etc/docker/daemon.json", '{"hosts": ["unix:///var/run/docker.sock", "tcp://0.0.0.0:2375"]}')
        self.assertEqual(status(self.f.report(), "docker-tcp"), "fail")

    def test_a_port_midgard_needs_in_use_fails(self):
        self.f.commands[("ss", "-H", "-tulnp")] = 'tcp LISTEN 0 128 127.0.0.1:5173 0.0.0.0:* users:(("nginx",pid=5,fd=3))\n'
        self.assertEqual(status(self.f.report(), "ports"), "fail")

    def test_pending_security_updates_warn(self):
        self.f.commands[("apt-get", "-s", "-o", "Debug::NoLocking=1", "upgrade")] = (
            "Inst openssl [3.0.2] (3.0.2-1 Ubuntu:24.04/noble-security [amd64])\n")
        self.assertEqual(status(self.f.report(), "security-updates"), "warn")


class Compromise(unittest.TestCase):
    def setUp(self):
        self.f = FakeHost()

    def tearDown(self):
        self.f.close()

    def test_a_second_root_account_fails_and_flags_compromise(self):
        self.f.write("/etc/passwd", "root:x:0:0::/root:/bin/bash\ntoor:x:0:0::/root:/bin/sh\n")
        r = self.f.report()
        self.assertEqual(status(r, "uid0"), "fail")
        self.assertTrue(r["compromise_failed"])
        self.assertIn("compromise", hc.markdown(r))

    def test_an_unexpected_listener_warns(self):
        self.f.commands[("ss", "-H", "-tulnp")] += 'tcp LISTEN 0 128 0.0.0.0:4444 0.0.0.0:* users:(("xmrig",pid=7,fd=3))\n'
        r = self.f.report()
        self.assertEqual(status(r, "listeners"), "warn")
        self.assertIn("xmrig", next(c["detail"] for c in r["checks"] if c["id"] == "listeners"))

    def test_out_of_tree_modules_warn(self):
        self.f.write("/proc/modules", "ext4 1 0 - Live 0x0\nnvidia 1 0 - Live 0x0 (POE)\n")
        self.assertEqual(status(self.f.report(), "kernel-modules"), "warn")

    def test_recently_changed_cron_and_keys_warn(self):
        self.f.write("/etc/cron.d/update", "* * * * * root /tmp/x\n", age_days=1)
        self.f.write("/home/me/.ssh/authorized_keys", "ssh-ed25519 AAAA test\n", age_days=1)
        r = self.f.report()
        self.assertEqual(status(r, "recent-cron"), "warn")
        self.assertEqual(status(r, "recent-keys"), "warn")

    def test_changed_system_files_fail_with_full(self):
        self.f.commands[("debsums", "-s", "-c")] = "/usr/bin/ssh\n/etc/ssh/ssh_config\n"
        r = self.f.report(full=True)
        self.assertEqual(status(r, "package-integrity"), "fail")
        detail = next(c["detail"] for c in r["checks"] if c["id"] == "package-integrity")
        self.assertIn("/usr/bin/ssh", detail)
        self.assertNotIn("/etc/ssh", detail, "changed configuration files are expected")

    def test_set_user_id_programs_in_container_images_and_merged_usr_are_not_unowned(self):
        find = ("find", "/usr", "/bin", "/sbin", "/opt", "/var", "/tmp", "/home", "/root", "-xdev", "-type", "f",
                "-perm", "-4000")
        self.f.commands[find] = ("/usr/bin/fusermount3\n"
                                 "/var/lib/containerd/io.containerd.snapshotter.v1.overlayfs/snapshots/3/fs/usr/bin/su\n"
                                 "/var/lib/docker/overlay2/abc/diff/usr/bin/passwd\n")
        # The package database records the merged-/usr file under /bin.
        self.f.commands[("dpkg", "-S", "/bin/fusermount3")] = "fuse3: /bin/fusermount3\n"
        self.assertEqual(status(self.f.report(full=True), "setuid"), "pass")
        self.f.commands[find] += "/usr/local/bin/backdoor\n"
        r = self.f.report(full=True)
        self.assertEqual(status(r, "setuid"), "fail")
        self.assertIn("/usr/local/bin/backdoor", next(c["detail"] for c in r["checks"] if c["id"] == "setuid"))

    def test_password_guessing_warns(self):
        self.f.commands[("journalctl", "-q", "--no-pager", "--since", "-24h", "_COMM=sshd")] = (
            "Failed password for root from 203.0.113.9\n" * 250)
        self.assertEqual(status(self.f.report(), "failed-logins"), "warn")


class Baseline(unittest.TestCase):
    def setUp(self):
        self.f = FakeHost()

    def tearDown(self):
        self.f.close()

    def test_password_and_root_ssh_warn(self):
        self.f.commands[("sshd", "-T")] = "permitrootlogin yes\npasswordauthentication yes\n"
        r = self.f.report()
        self.assertEqual(status(r, "ssh-passwords"), "warn")
        self.assertEqual(status(r, "ssh-root"), "warn")

    def test_no_firewall_updates_or_intrusion_protection_warns(self):
        for k in [("ufw", "status"), ("systemctl", "is-active", "unattended-upgrades"),
                  ("systemctl", "is-active", "sshguard")]:
            self.f.commands.pop(k)
        r = self.f.report()
        for cid in ("firewall", "auto-updates", "intrusion"):
            self.assertEqual(status(r, cid), "warn", cid)

    def test_an_nftables_default_drop_counts_as_a_firewall(self):
        self.f.commands.pop(("ufw", "status"))
        self.f.commands[("nft", "list", "ruleset")] = "table inet f {\n chain input {\n type filter hook input priority 0; policy drop;\n }\n}\n"
        self.assertEqual(status(self.f.report(), "firewall"), "pass")

    def test_a_kernel_setting_off_the_baseline_warns(self):
        self.f.write("/proc/sys/net/ipv4/conf/all/accept_redirects", "1\n")
        r = self.f.report()
        self.assertEqual(status(r, "sysctl"), "warn")
        self.assertIn("accept_redirects", next(c["detail"] for c in r["checks"] if c["id"] == "sysctl"))


if __name__ == "__main__":
    unittest.main()
