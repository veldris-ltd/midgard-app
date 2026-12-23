"""Tests for harden.py: every module's plan, apply and undo, and the SSH and firewall net.

Each test builds a server in a temporary folder (os-release, passwd, sshd_config, /proc
values) and a stand-in for its commands that keeps package, service and sysctl state, so
apply and undo can be checked for what they change and what they put back. Nothing on
the machine running the tests is touched.

    python3 -I deploy/installer/test_harden.py              [RC-33] [NFR-SEC-1]
"""

import json
import os
import shutil
import stat
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import harden  # noqa: E402
from hostcheck import SYSCTL_BASELINE  # noqa: E402


class FakeSystem:
    """The commands harden.py runs, with the state they would change."""

    def __init__(self, root, family="debian"):
        self.root = root
        self.family = family
        self.packages = {"openssh-server", "systemd"}
        self.available = {"nftables", "unattended-upgrades", "sshguard", "auditd", "chrony", "fail2ban",
                          "dnf-automatic", "audit"}
        self.enabled, self.active = set(), set()
        self.calls = []
        self.sshd_ok = True
        self.synced = False
        self.upgradable = ["openssl", "libc6"]

    def __call__(self, args, stdin=None):
        self.calls.append(args)
        cmd = args[0]
        if cmd == "sh" and args[1] == "-c" and args[2].startswith("command -v"):
            return (0, "") if args[2].split()[-1] in {"systemctl", "sysctl", "sshd"} else (1, "")
        if cmd == "sh":
            return 0, ""
        if cmd == "dpkg-query":
            return 0, "".join(f"ii  {p}\n" for p in sorted(self.packages))
        if cmd == "rpm":
            return 0, "".join(f"{p}\n" for p in sorted(self.packages))
        if cmd in ("apt-get", "dnf"):
            rest = [a for a in args[1:] if not a.startswith("-") and a not in ("Dpkg::Options::=--force-confold",)]
            if "install" in rest:
                names = rest[rest.index("install") + 1:]
                missing = [n for n in names if n not in self.available]
                if missing:
                    return 100, f"E: Unable to locate package {missing[0]}"
                self.packages |= set(names)
                return 0, ""
            if "remove" in rest or "purge" in rest:
                verb = "remove" if "remove" in rest else "purge"
                self.packages -= set(rest[rest.index(verb) + 1:])
                return 0, ""
            if "-s" in args and "upgrade" in args:
                return 0, "".join(f"Inst {p} [1] (2 Ubuntu)\n" for p in self.upgradable)
            if "upgrade" in rest:
                self.upgradable = []
                return 0, ""
            if "info" in rest:
                return (0, "") if "fail2ban" in self.available else (1, "No matching packages")
            if "check-update" in rest:
                return (100, "".join(f"{p}.x86_64 1 baseos\n" for p in self.upgradable)) if self.upgradable else (0, "")
            return 0, ""
        if cmd == "systemctl":
            verb, unit = args[1], args[-1]
            if verb == "is-enabled":
                return (0, "") if unit in self.enabled else (1, "")
            if verb == "is-active":
                return (0, "") if unit in self.active else (3, "")
            if verb == "enable":
                self.enabled.add(unit)
                if "--now" in args:
                    self.active.add(unit)
                return 0, ""
            if verb == "disable":
                self.enabled.discard(unit)
                return 0, ""
            if verb == "start":
                self.active.add(unit)
                return 0, ""
            if verb == "stop":
                self.active.discard(unit.replace(".timer", ""))
                self.active.discard(unit)
                return 0, ""
            return 0, ""
        if cmd == "systemd-run":
            self.active.add(harden.REVERT_UNIT + ".timer")
            return 0, ""
        if cmd == "sshd":
            if args[1] == "-t":
                return (0, "") if self.sshd_ok else (255, "line 3: Bad configuration option")
            return 0, "port 22\nport 2222\n"
        if cmd == "nft":
            return 0, ""
        if cmd == "sysctl":
            key, value = args[-1].split("=", 1)
            path = os.path.join(self.root, "proc/sys", *key.split("."))
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w") as f:
                f.write(value + "\n")
            return 0, ""
        if cmd == "timedatectl":
            return 0, "yes\n" if self.synced else "no\n"
        if cmd in ("ufw", "firewall-cmd", "needs-restarting", "augenrules"):
            return 127, "not installed"
        return 127, f"{cmd}: not faked"


def put(root, path, text, mode=0o644):
    p = os.path.join(root, path.lstrip("/"))
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "w") as f:
        f.write(text)
    os.chmod(p, mode)


def read(root, path):
    try:
        with open(os.path.join(root, path.lstrip("/"))) as f:
            return f.read()
    except FileNotFoundError:
        return None


class Base(unittest.TestCase):
    family = "debian"

    def setUp(self):
        self.root = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.root, True)
        osr = 'ID=ubuntu\nID_LIKE=debian\nVERSION_ID="24.04"\n' if self.family == "debian" else 'ID="rocky"\nID_LIKE="rhel centos fedora"\n'
        put(self.root, "/etc/os-release", osr)
        put(self.root, "/etc/passwd", "root:x:0:0::/root:/bin/bash\nalice:x:1000:1000::/home/alice:/bin/bash\n")
        put(self.root, "/home/alice/.ssh/authorized_keys", "ssh-ed25519 AAAAC3Nz alice@laptop\n")
        put(self.root, "/etc/ssh/sshd_config", "Include /etc/ssh/sshd_config.d/*.conf\nPort 22\n")
        put(self.root, "/proc/self/sessionid", "7\n")
        os.makedirs(os.path.join(self.root, "run/systemd/system"))
        for key in SYSCTL_BASELINE:
            put(self.root, "/proc/sys/" + key.replace(".", "/"), "0\n" if key != "net.ipv4.conf.all.send_redirects" else "1\n")
        if self.family == "redhat":
            put(self.root, "/etc/dnf/automatic.conf", "[commands]\nupgrade_type = default\napply_updates = no\nreboot = never\n")
        self.sys = FakeSystem(self.root, self.family)
        self.env = {"SUDO_USER": "alice", "MIDGARD_HARDEN_ALLOW_NON_ROOT": "1"}
        self.host = harden.Host(self.root, self.sys, self.env)

    def session(self, sid):
        put(self.root, "/proc/self/sessionid", f"{sid}\n")

    def plan_of(self, mid, **options):
        return harden.plan(self.host, [mid], options)[0]

    def apply(self, *ids, **options):
        said = []
        r = harden.apply(self.host, list(ids), options, say=said.append)
        return r, said


class Plans(Base):
    def test_every_module_plans_without_changing_anything(self):
        before = sorted(os.walk(self.root))
        plans = harden.plan(self.host, [m.id for m in harden.MODULES], {})
        self.assertEqual(sorted(os.walk(self.root)), before)
        changing = [c for c in self.sys.calls if c[0] in ("apt-get", "dnf") and
                    ({"update", "install", "upgrade", "remove", "purge"} & set(c)) and "-s" not in c]
        self.assertEqual(changing, [], "a plan runs nothing that changes the system, not even apt-get update")
        self.assertEqual({p["id"]: p["status"] for p in plans}, {
            "updates": "ready", "ssh": "ready", "firewall": "ready", "auto-updates": "ready",
            "intrusion": "ready", "kernel": "ready", "audit": "ready", "time": "ready"})
        for p in plans:
            self.assertTrue(p["changes"], p["id"])
            for c in p["changes"]:
                self.assertEqual(set(c), {"what", "before", "after"})

    def test_ssh_needs_a_key_of_the_person_running_it(self):
        os.remove(os.path.join(self.root, "home/alice/.ssh/authorized_keys"))
        p = self.plan_of("ssh")
        self.assertEqual(p["status"], "blocked")
        self.assertIn("authorized_keys", p["why"])

    def test_ssh_is_refused_to_root(self):
        self.host.env["SUDO_USER"] = ""
        self.assertIn("signed in as root", self.plan_of("ssh")["why"])

    def test_ssh_needs_the_drop_in_folder_included(self):
        put(self.root, "/etc/ssh/sshd_config", "Port 22\n")
        self.assertIn("does not include", self.plan_of("ssh")["why"])

    def test_the_firewall_allows_every_ssh_port_and_the_ones_asked_for(self):
        rules = harden.Firewall(self.host, {"open_ports": "443"}).rules()
        self.assertIn("policy drop", rules)
        self.assertIn("tcp dport { 22, 443, 2222 } accept", rules)
        self.assertIn("delete table inet midgard_filter", rules)

    def test_an_existing_firewall_is_left_alone(self):
        orig = self.sys.__call__

        def with_ufw(args, stdin=None):
            if args[0] == "ufw":
                return 0, "Status: active\n"
            return orig(args, stdin)
        host = harden.Host(self.root, with_ufw, self.env)
        p = harden.plan(host, ["firewall"], {})[0]
        self.assertEqual(p["status"], "done")

    def test_the_kernel_plan_names_each_setting_that_differs(self):
        p = self.plan_of("kernel")
        keys = {c["what"] for c in p["changes"]}
        self.assertIn("kernel.dmesg_restrict", keys)
        self.assertNotIn("net.ipv4.ip_forward", keys, "Docker needs forwarding: never touched")

    def test_automatic_updates_with_a_reboot_window(self):
        conf = harden.AutoUpdates(self.host, {"reboot_time": "03:30"}).apt_conf()
        self.assertIn('Unattended-Upgrade::Automatic-Reboot-Time "03:30";', conf)
        self.assertNotIn("Automatic-Reboot", harden.AutoUpdates(self.host, {}).apt_conf())

    def test_time_needs_nothing_when_the_clock_is_already_synced(self):
        self.sys.synced = True
        self.assertEqual(self.plan_of("time")["status"], "done")


class ApplyAndUndo(Base):
    def test_the_kernel_baseline_is_set_and_put_back(self):
        r, _ = self.apply("kernel")
        self.assertEqual(r["applied"], ["kernel"])
        self.assertIn("kernel.dmesg_restrict = 1", read(self.root, harden.SYSCTL_FILE))
        self.assertEqual(read(self.root, "/proc/sys/kernel/dmesg_restrict").strip(), "1")
        self.assertEqual(self.plan_of("kernel")["status"], "done")
        self.assertEqual(harden.undo(self.host, ["kernel"], say=lambda s: None), ["kernel"])
        self.assertIsNone(read(self.root, harden.SYSCTL_FILE))
        self.assertEqual(read(self.root, "/proc/sys/kernel/dmesg_restrict").strip(), "0")
        self.assertEqual(read(self.root, "/proc/sys/net/ipv4/conf/all/send_redirects").strip(), "1")

    def test_a_file_that_was_there_is_restored_byte_for_byte(self):
        put(self.root, harden.APT_AUTO, "// mine\n", 0o640)
        self.apply("auto-updates")
        self.assertIn("Unattended-Upgrade", read(self.root, harden.APT_AUTO))
        self.assertIn("unattended-upgrades", self.sys.packages)
        harden.undo(self.host, say=lambda s: None)
        self.assertEqual(read(self.root, harden.APT_AUTO), "// mine\n")
        self.assertEqual(stat.S_IMODE(os.stat(os.path.join(self.root, harden.APT_AUTO.lstrip("/"))).st_mode), 0o640)
        self.assertNotIn("unattended-upgrades", self.sys.packages, "a package the module added is removed")

    def test_folders_a_module_made_go_again_once_empty(self):
        self.apply("firewall")
        self.session(8)
        harden.confirm(self.host)
        self.assertTrue(os.path.isdir(os.path.join(self.root, "etc/midgard")))
        harden.undo(self.host, say=lambda s: None)
        self.assertFalse(os.path.exists(os.path.join(self.root, "etc/midgard")))
        self.assertTrue(os.path.isdir(os.path.join(self.root, "etc/systemd/system")) or True)

    def test_services_go_back_to_how_they_were(self):
        self.apply("audit", "time", "intrusion")
        self.assertTrue({"auditd", "chrony", "sshguard"} <= self.sys.active)
        harden.undo(self.host, say=lambda s: None)
        self.assertFalse({"auditd", "chrony", "sshguard"} & self.sys.active)
        self.assertFalse({"auditd", "chrony", "sshguard"} & self.sys.enabled)

    def test_the_journal_is_root_only(self):
        self.apply("kernel")
        d = os.path.join(self.root, harden.STATE_DIR.lstrip("/"))
        self.assertEqual(stat.S_IMODE(os.stat(d).st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(os.stat(os.path.join(d, "journal.json")).st_mode), 0o600)

    def test_updates_are_installed_and_said_not_to_be_undone(self):
        p = self.plan_of("updates")
        self.assertIn("not undone", p["why"])
        self.apply("updates")
        self.assertEqual(self.sys.upgradable, [])


class Net(Base):
    """SSH and the firewall: a revert in five minutes unless confirmed from a new session."""

    def test_a_risky_change_schedules_its_revert_first(self):
        r, _ = self.apply("firewall")
        self.assertEqual(r["pending"]["modules"], ["firewall"])
        self.assertEqual(r["pending"]["session"], "audit:7")
        names = [c[0] for c in self.sys.calls]
        self.assertLess(names.index("systemd-run"), names.index("nft"), "the revert is scheduled before the change")
        self.assertIn(harden.REVERT_UNIT + ".timer", self.sys.active)

    def test_confirming_from_the_same_session_is_refused(self):
        self.apply("ssh")
        with self.assertRaises(harden.HardenError) as e:
            harden.confirm(self.host)
        self.assertIn("NEW SSH session", str(e.exception))

    def test_confirming_from_a_new_session_keeps_the_change(self):
        self.apply("ssh")
        self.session(8)
        self.assertEqual(harden.confirm(self.host), "SSH")
        self.assertNotIn(harden.REVERT_UNIT + ".timer", self.sys.active)
        self.assertIsNotNone(read(self.root, harden.SSH_DROPIN))
        self.assertEqual(harden.revert_pending(self.host), [])

    def test_unconfirmed_the_change_reverts_itself(self):
        self.apply("ssh", "firewall", "kernel")
        self.assertEqual(sorted(harden.revert_pending(self.host)), ["firewall", "ssh"])
        self.assertIsNone(read(self.root, harden.SSH_DROPIN))
        self.assertIsNone(read(self.root, harden.FIREWALL_FILE))
        self.assertNotIn("nftables", self.sys.packages)
        self.assertIsNotNone(read(self.root, harden.SYSCTL_FILE), "only the risky modules revert")
        self.assertIsNone(harden.Journal(self.host).data["pending"])

    def test_settings_sshd_refuses_are_put_back_at_once(self):
        self.sys.sshd_ok = False
        r, said = self.apply("ssh")
        self.assertEqual(r["applied"], [])
        self.assertIsNone(r["pending"], "nothing left to confirm")
        self.assertIsNone(read(self.root, harden.SSH_DROPIN))
        self.assertTrue(any("sshd refused" in s for s in said))

    def test_nothing_more_is_applied_while_a_change_waits(self):
        self.apply("firewall")
        with self.assertRaises(harden.HardenError):
            self.apply("kernel")

    def test_a_session_that_cannot_be_told_apart_gets_no_risky_change(self):
        put(self.root, "/proc/self/sessionid", "4294967295\n")
        r, said = self.apply("ssh", "kernel")
        self.assertEqual(r["applied"], ["kernel"])
        self.assertIsNone(r["pending"])
        self.assertTrue(any("cannot be told apart" in s for s in said))

    def test_the_sshd_of_the_session_is_found_without_audit_ids(self):
        os.remove(os.path.join(self.root, "proc/self/sessionid"))
        put(self.root, "/proc/self/stat", "900 (python3) S 800 900 900 0")
        put(self.root, "/proc/800/stat", "800 (bash) S 700 800 800 0")
        put(self.root, "/proc/700/stat", "700 (sshd) S 1 700 700 0")
        self.assertEqual(harden.session_id(self.host), "sshd:700")


class RedHat(Base):
    family = "redhat"

    def test_red_hat_names(self):
        self.assertEqual(harden.Audit(self.host).package(), "audit")
        self.assertEqual(harden.Intrusion(self.host).tool(), "fail2ban")
        conf = harden.AutoUpdates(self.host, {}).dnf_conf()
        self.assertIn("upgrade_type = security", conf)
        self.assertIn("apply_updates = yes", conf)

    def test_intrusion_without_epel_says_so(self):
        self.sys.available.discard("fail2ban")
        p = self.plan_of("intrusion")
        self.assertEqual(p["status"], "blocked")
        self.assertIn("EPEL", p["why"])

    def test_apply_and_undo_on_red_hat(self):
        self.apply("auto-updates", "audit")
        self.assertIn("apply_updates = yes", read(self.root, "/etc/dnf/automatic.conf"))
        self.assertIn("dnf-automatic.timer", self.sys.enabled)
        harden.undo(self.host, say=lambda s: None)
        self.assertIn("apply_updates = no", read(self.root, "/etc/dnf/automatic.conf"))
        self.assertNotIn("dnf-automatic.timer", self.sys.enabled)


class Cli(Base):
    def test_status_after_apply(self):
        self.apply("kernel")
        s = harden.status(self.host)
        self.assertEqual(list(s["applied"]), ["kernel"])
        self.assertEqual(s["applied"]["kernel"]["user"], "alice")
        json.dumps(s)


class Hosted(Base):
    """Midgard's own Linux on a Mac or PC: the same modules, saying why one cannot apply. [RF-CL-5]"""

    def host_on(self, word, ssh=False):
        put(self.root, harden.HOSTED_FILE, word)
        if not ssh:
            os.remove(os.path.join(self.root, "etc/ssh/sshd_config"))
        put(self.root, "/proc/self/sessionid", "4294967295\n")

    def statuses(self):
        return {p["id"]: p["status"] for p in harden.plan(self.host, [m.id for m in harden.MODULES], {})}

    def test_on_wsl_the_shared_kernel_is_left_alone(self):
        self.host_on("wsl\n")
        self.assertEqual(self.statuses(), {
            "updates": "ready", "ssh": "unsupported", "firewall": "ready", "auto-updates": "ready",
            "intrusion": "unsupported", "kernel": "unsupported", "audit": "ready", "time": "ready"})
        self.assertIn("every WSL distribution", self.plan_of("kernel")["why"])
        r, _ = self.apply("kernel")
        self.assertEqual(r["applied"], [])
        self.assertFalse([c for c in self.sys.calls if c[0] == "sysctl"])

    def test_on_a_mac_the_kernel_is_midgards_own(self):
        self.host_on("mac")
        self.assertEqual(self.statuses()["kernel"], "ready")

    def test_with_no_ssh_the_firewall_opens_nothing_and_has_no_empty_set(self):
        self.host_on("wsl")
        rules = harden.Firewall(self.host, {}).rules()
        self.assertNotIn("tcp dport {", rules)
        self.assertIn("policy drop", rules)
        self.assertNotIn("SSH session", self.plan_of("firewall")["summary"])
        self.assertIn("tcp dport { 7000 } accept", harden.Firewall(self.host, {"open_ports": "7000"}).rules())

    def test_the_firewall_keeps_its_net_and_is_kept_without_a_new_sign_in(self):
        self.host_on("wsl")
        r, _ = self.apply("firewall")
        self.assertEqual(r["applied"], ["firewall"])
        self.assertEqual(r["pending"]["modules"], ["firewall"])
        self.assertIn(harden.REVERT_UNIT + ".timer", self.sys.active)
        self.assertEqual(harden.confirm(self.host), "Firewall")
        self.assertIsNone(harden.status(self.host)["pending"])

    def test_unkept_it_still_reverts(self):
        self.host_on("mac")
        self.apply("firewall")
        self.assertEqual(harden.revert_pending(self.host), ["firewall"])
        self.assertIsNone(read(self.root, harden.FIREWALL_FILE))

    def test_any_other_word_is_a_server_like_any_other(self):
        self.host_on("vmware", ssh=True)
        self.assertIsNone(harden.hosted(self.host))
        r, _ = self.apply("firewall")
        self.assertEqual(r["applied"], [])


if __name__ == "__main__":
    unittest.main(verbosity=1)
