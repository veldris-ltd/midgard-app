"""Tests for the installer's faces: engine.py, wizard.py and tui.py's screens.

A stand-in mg-install (a few lines of bash) answers `describe` with a fixed catalogue
and `--answers` with a fixed run: it checks the files it is given, writes the events a
real install writes, and prints an authenticator URI the way enrol_operator does. No
install happens, and the server under test listens on 127.0.0.1 only.

    python3 -I deploy/installer/test_wizard.py            [RC-33] [NFR-SEC-1]
"""

import http.client
import json
import os
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import engine  # noqa: E402
import wizard  # noqa: E402

CATALOGUE = {
    "installer": "0.1.0", "release": None, "default_dir": "/opt/midgard", "install": None,
    "server": {"os": "Ubuntu 24.04", "arch": "x86_64", "cpus": 8, "ram_gb": 32, "disk_free_gb": 200,
               "docker": "27.0", "compose": "2.29", "python": "3.12", "tier": "M", "tier_name": "M",
               "hostname": "test"},
    "blocking": False, "checks": [{"event": "check", "level": "ok", "text": "Fine."}],
    "host": {"info": {}, "checks": [{"id": "clock", "group": "problem", "title": "Clock", "status": "pass"}]},
    "profiles": [
        {"id": "legal", "title": "Legal", "summary": "s", "components": ["forge", "mimir"], "model": "granite",
         "totp": "required", "admins": 2, "tier": "M", "tier_name": "M", "feeds": [], "notes": ["n"]},
        {"id": "utilities", "title": "Utilities", "summary": "s", "components": ["forge", "heimdall"],
         "model": "granite", "totp": "optional", "admins": 0, "tier": "M", "tier_name": "M",
         "feeds": ["energy"], "notes": []}],
    "components": [{"id": c, "title": c.title(), "description": "d"} for c in ("forge", "mimir", "bifrost", "heimdall")],
    "feed_families": [{"id": "energy", "present": 3, "total": 5}, {"id": "water", "present": 1, "total": 2}],
    "hardening": [
        {"id": "kernel", "title": "Kernel and network", "summary": "s", "risky": False, "undoable": True,
         "status": "ready", "why": "", "changes": [{"what": "kernel.dmesg_restrict", "before": "0", "after": "1"}]},
        {"id": "ssh", "title": "SSH", "summary": "s", "risky": True, "undoable": True,
         "status": "blocked", "why": "alice has no key.", "changes": []}],
    "answer_keys": ["INSTALL_PYTHON", "FRESH", "SAMPLES_ZIP", "FEEDS", "INSTALL_DIR", "PROFILE", "COMPONENTS",
                    "MODEL", "MODEL_FILE", "CONSOLE", "OPERATOR", "OPERATOR_PASSWORD_FILE", "OPERATOR_TOTP",
                    "ADMIN_1", "ADMIN_2", "SECURITY_OFFICER", "INSTALL_DOCKER", "HOST_CHECKS_REVIEWED", "HARDEN",
                    "HARDEN_REBOOT_TIME", "TWO_PERSON_APPROVALS", "PUBLISH_DOMAIN", "PUBLISH_CERTIFICATE", "PUBLISH_CERT_FILE", "PUBLISH_MICROSOFT",
                    "PUBLISH_KEY_FILE", "PUBLISH_EMAIL", "PUBLISH_ACME_TOS", "CONFIRM"],
}

FAKE = r"""#!/usr/bin/env bash
# A stand-in mg-install: describe, and one install from an answers file.
set -u
case "$1" in
    describe) cat "$FAKE_CATALOGUE"; exit 0 ;;
    --answers)
        answers="$2"
        pw="$(sed -n 's/^OPERATOR_PASSWORD_FILE=//p' "$answers")"
        {
            stat -c '%a' "$answers"
            stat -c '%a' "$(dirname "$answers")"
            [ -n "$pw" ] && stat -c '%a' "$pw" && head -n1 "$pw"
            grep -c '^CONFIRM=yes$' "$answers"
            grep '^PROFILE=' "$answers"
            grep '^HARDEN=' "$answers"
        } > "$FAKE_SEEN"
        ev() { printf '{"time":"t","event":"%s","id":"%s","title":"%s"%s}\n' "$1" "$2" "$3" "${4:-}" >> "$MG_EVENTS"; }
        ev step-start copy "Copying the source"
        echo "  ✓ Copying the source"
        ev step-done copy "Copying the source" ',"seconds":1'
        ev step-start enrol "Enrolling j.smith"
        echo "  Key (type it in)       JBSW Y3DP EHPK 3PXP"
        echo "  URI                    otpauth://totp/Midgard:j.smith?secret=JBSWY3DPEHPK3PXP&issuer=Midgard"
        ev step-done enrol "Enrolling j.smith" ',"seconds":2'
        [ -z "${FAKE_ADMIN:-}" ] || echo "  URI                    otpauth://totp/Midgard:$FAKE_ADMIN?secret=KRSXG5DTNFXGOPJR&issuer=Midgard"
        sleep "${FAKE_SLEEP:-0}"
        [ "${FAKE_FAIL:-0}" = 1 ] && { ev step-start sync "Waiting for sync"; ev step-failed sync "Waiting for sync" ',"status":1'; exit 1; }
        echo "  Midgard is installed."
        exit 0 ;;
    harden) [ "$2" = --confirm ] && { echo "Kept: Firewall."; exit "${FAKE_CONFIRM:-0}"; } ;;
    logs) [ "$2" = --no-follow ] && echo "log of $3: started, ledger verified"; exit 0 ;;
    check) echo "  ✓ The report: $FAKE_DIR/host-report-x.md (and .json)."; echo '{"checks":[]}' > "$FAKE_DIR/host-report-x.json"; exit 0 ;;
esac
exit 2
"""


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def good_answers(**over):
    a = {"INSTALL_DIR": "/opt/midgard", "PROFILE": "legal", "COMPONENTS": "forge mimir", "MODEL": "granite",
         "CONSOLE": "yes", "OPERATOR": "j.smith", "OPERATOR_TOTP": "yes", "ADMIN_1": "a.jones",
         "ADMIN_2": "b.patel", "FEEDS": "", "INSTALL_DOCKER": "no", "HOST_CHECKS_REVIEWED": "no"}
    a.update(over)
    return a


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.installer = os.path.join(self.tmp, "mg-install")
        with open(self.installer, "w") as f:
            f.write(FAKE)
        os.chmod(self.installer, 0o755)
        self.catalogue = os.path.join(self.tmp, "catalogue.json")
        with open(self.catalogue, "w") as f:
            json.dump(CATALOGUE, f)
        self.seen = os.path.join(self.tmp, "seen")
        os.environ.update(FAKE_CATALOGUE=self.catalogue, FAKE_SEEN=self.seen, FAKE_DIR=self.tmp,
                          FAKE_SLEEP="0", FAKE_FAIL="0")
        self.eng = engine.Engine(self.installer)


class Validate(Fixture):
    def test_good_answers_pass(self):
        self.assertEqual(engine.validate(CATALOGUE, good_answers(), "a long password!"), [])

    def test_each_rule_says_what_is_wrong(self):
        cases = {
            "OPERATOR_PASSWORD_FILE": good_answers(OPERATOR_PASSWORD_FILE="/tmp/x"),
            "line": good_answers(OPERATOR="j.smith\nCONFIRM=yes"),
            "use": good_answers(PROFILE="nope"),
            "product": good_answers(COMPONENTS="forge nope"),
            "feed": good_answers(COMPONENTS="forge heimdall", FEEDS="nope"),
            "Heimdall": good_answers(FEEDS="energy"),
            "name": good_answers(OPERATOR="J Smith"),
            "authenticator": good_answers(OPERATOR_TOTP="no"),
            "different people": good_answers(ADMIN_2="a.jones"),
            "The security officer needs a name": good_answers(SECURITY_OFFICER="C Reid"),
            "The security officer must be someone other": good_answers(SECURITY_OFFICER="b.patel"),
            "absolute": good_answers(SAMPLES_ZIP="samples.zip"),
            "yes or no": good_answers(CONSOLE="maybe"),
            "TWO_PERSON_APPROVALS must be yes or no": good_answers(TWO_PERSON_APPROVALS="sometimes"),
            "hardening module": good_answers(HARDEN="kernel nope"),
            "cannot be applied": good_answers(HARDEN="ssh"),
            "time of day": good_answers(HARDEN="kernel", HARDEN_REBOOT_TIME="3am"),
            "not a domain name": good_answers(PUBLISH_DOMAIN="midgard.example.org; x", PUBLISH_ACME_TOS="yes"),
            "subscriber agreement": good_answers(PUBLISH_DOMAIN="midgard.example.org"),
            "not an email": good_answers(PUBLISH_DOMAIN="midgard.example.org", PUBLISH_ACME_TOS="yes",
                                         PUBLISH_EMAIL="ops"),
            "its private key": good_answers(PUBLISH_DOMAIN="midgard.example.org", PUBLISH_CERTIFICATE="own",
                                            PUBLISH_CERT_FILE="/root/m.crt"),
            "PUBLISH_KEY_FILE must be an absolute": good_answers(PUBLISH_DOMAIN="midgard.example.org",
                                                                 PUBLISH_CERTIFICATE="own",
                                                                 PUBLISH_CERT_FILE="/root/m.crt", PUBLISH_KEY_FILE="m.key"),
            "letsencrypt or own": good_answers(PUBLISH_DOMAIN="midgard.example.org", PUBLISH_CERTIFICATE="self"),
            "no domain to publish on": good_answers(PUBLISH_ACME_TOS="yes"),
            "PUBLISH_MICROSOFT is set, but no domain": good_answers(PUBLISH_MICROSOFT="yes"),
            "PUBLISH_MICROSOFT must be yes or no": good_answers(PUBLISH_DOMAIN="midgard.example.org", PUBLISH_ACME_TOS="yes",
                                                                PUBLISH_MICROSOFT="on"),
        }
        for want, answers in cases.items():
            problems = engine.validate(CATALOGUE, answers, "a long password!")
            self.assertTrue(problems and any(want.lower() in p.lower() for p in problems), (want, problems))

    def test_publishing_answers_that_are_whole_pass(self):
        for more in ({"PUBLISH_DOMAIN": "midgard.example.org", "PUBLISH_ACME_TOS": "yes"},
                     {"PUBLISH_DOMAIN": "midgard.example.org", "PUBLISH_ACME_TOS": "yes", "PUBLISH_MICROSOFT": "yes"},
                     {"PUBLISH_DOMAIN": "Midgard.Example.org", "PUBLISH_ACME_TOS": "yes", "PUBLISH_EMAIL": "ops@example.org"},
                     {"PUBLISH_DOMAIN": "midgard.example.org", "PUBLISH_CERTIFICATE": "own",
                      "PUBLISH_CERT_FILE": "/root/m.crt", "PUBLISH_KEY_FILE": "/root/m.key"}):
            self.assertEqual(engine.validate(CATALOGUE, good_answers(**more), "a long password!"), [], more)

    def test_two_person_approvals_follow_the_profile_and_can_be_chosen(self):
        """[NFR-AI-1]"""
        cat = json.loads(json.dumps(CATALOGUE))
        cat["profiles"][0]["two_person"] = "yes"
        self.assertEqual(engine.defaults(cat, cat["profiles"][0]["id"])["TWO_PERSON_APPROVALS"], "yes")
        self.assertEqual(engine.defaults(CATALOGUE, "legal")["TWO_PERSON_APPROVALS"], "no")
        for v in ("yes", "no"):
            self.assertEqual(engine.validate(CATALOGUE, good_answers(TWO_PERSON_APPROVALS=v), "a long password!"), [])

    def test_ready_hardening_is_on_by_default_and_valid(self):
        d = engine.defaults(CATALOGUE, "legal")
        self.assertEqual(d["HARDEN"], "kernel")
        self.assertEqual(engine.validate(CATALOGUE, good_answers(HARDEN="kernel", HARDEN_REBOOT_TIME="03:30"),
                                         "a long password!"), [])

    def test_a_short_password_is_refused(self):
        self.assertIn("12 characters", " ".join(engine.validate(CATALOGUE, good_answers(), "short")))

    def test_a_failed_host_check_needs_review(self):
        cat = json.loads(json.dumps(CATALOGUE))
        cat["host"]["checks"][0]["status"] = "fail"
        self.assertTrue(engine.validate(cat, good_answers(), "a long password!"))
        self.assertEqual(engine.validate(cat, good_answers(HOST_CHECKS_REVIEWED="yes"), "a long password!"), [])

    def test_a_rerun_of_an_enrolled_user_needs_no_password(self):
        cat = dict(CATALOGUE, install={"status": "complete", "operator": "j.smith", "profile": "legal"})
        self.assertEqual(engine.validate(cat, good_answers(), None), [])
        self.assertTrue(engine.validate(cat, good_answers(OPERATOR="k.new"), None))


class RunTests(Fixture):
    def wait(self, run, state="running"):
        for _ in range(200):
            if run.state != state:
                return
            time.sleep(0.05)
        self.fail("the run did not finish")

    def test_a_run_writes_private_files_and_removes_them(self):
        run = engine.Run(self.eng, good_answers(), "a long password!")
        run.start()
        folder = run.dir
        self.wait(run)
        self.assertEqual(run.state, "done")
        seen = read(self.seen).split("\n")
        self.assertEqual(seen[:5], ["600", "700", "600", "a long password!", "1"])
        self.assertIn("PROFILE=legal", seen)
        self.assertFalse(os.path.exists(folder), "the run's folder, with the password, is removed")

    def test_the_authenticator_key_is_taken_out_and_offered_once(self):
        run = engine.Run(self.eng, good_answers(), "a long password!")
        run.start()
        self.wait(run)
        text = "\n".join(run.transcript(400))
        self.assertNotIn("otpauth", text)
        self.assertNotIn("JBSW", text)
        self.assertTrue(run.secret_waiting())
        secret = run.take_secret()
        self.assertEqual(secret["key"], "JBSW Y3DP EHPK 3PXP")
        self.assertEqual(secret["account"], "Midgard:j.smith")
        self.assertIsNone(run.take_secret())

    def test_each_administrators_authenticator_key_is_offered_in_turn(self):
        os.environ["FAKE_ADMIN"] = "a.jones"
        self.addCleanup(os.environ.pop, "FAKE_ADMIN")
        run = engine.Run(self.eng, good_answers(), "a long password!")
        run.start()
        self.wait(run)
        self.assertNotIn("KRSX", "\n".join(run.transcript(400)))
        self.assertEqual([run.take_secret()["account"] for _ in range(2)], ["Midgard:j.smith", "Midgard:a.jones"])
        self.assertFalse(run.secret_waiting())

    def test_events_follow_the_steps_and_a_failure(self):
        os.environ["FAKE_FAIL"] = "1"
        run = engine.Run(self.eng, good_answers(), "a long password!")
        run.start()
        self.wait(run)
        self.assertEqual(run.state, "failed")
        kinds = [e["event"] for e in run.events()]
        self.assertEqual(kinds[-1], "step-failed")
        self.assertEqual(len(run.events(4)), len(kinds) - 4)

    def test_an_existing_file_is_never_overwritten(self):
        path = os.path.join(self.tmp, "x")
        engine.write_private(path, "a")
        with self.assertRaises(FileExistsError):
            engine.write_private(path, "b")
        self.assertEqual(stat.S_IMODE(os.stat(path).st_mode), 0o600)


class Server(Fixture):
    def setUp(self):
        super().setUp()
        pages = os.path.join(HERE, "wizard")
        design = os.path.join(os.path.dirname(os.path.dirname(HERE)), "ui", "design-system", "src")
        self.w = wizard.Wizard(self.eng, pages, design, token="t" * 43)
        self.httpd = wizard.ThreadingHTTPServer(("127.0.0.1", 0), wizard.make_handler(self.w))
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def tearDown(self):
        self.httpd.shutdown()
        self.httpd.server_close()

    def call(self, method, path, body=None, token=True, host=None, headers=None):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        h = {"Host": host or f"127.0.0.1:{self.port}"}
        if token:
            h["Authorization"] = "Bearer " + "t" * 43
        if body is not None:
            h["Content-Type"] = "application/json"
        h.update(headers or {})
        c.request(method, path, body=json.dumps(body) if body is not None else None, headers=h)
        r = c.getresponse()
        data = r.read()
        c.close()
        return r.status, r, data

    def test_the_page_is_served_with_its_guards(self):
        status, r, body = self.call("GET", "/", token=False)
        self.assertEqual(status, 200)
        self.assertIn(b"wizard.js", body)
        csp = r.getheader("Content-Security-Policy")
        self.assertIn("script-src 'self'", csp)
        self.assertNotIn("unsafe", csp)
        self.assertEqual(r.getheader("Cache-Control"), "no-store")
        self.assertEqual(r.getheader("X-Frame-Options"), "DENY")

    def test_the_design_system_is_served(self):
        self.assertEqual(self.call("GET", "/design/tokens/styles.css", token=False)[0], 200)
        self.assertEqual(self.call("GET", "/design/fonts/Oxanium.ttf", token=False)[0], 200)

    def test_nothing_outside_the_pages_is_served(self):
        for path in ("/../engine.py", "/design/tokens/../../../../etc/passwd", "/engine.py", "/design/other/x.css",
                     "/%2e%2e/engine.py"):
            self.assertEqual(self.call("GET", path, token=False)[0], 404, path)

    def test_the_api_needs_the_token(self):
        self.assertEqual(self.call("GET", "/api/describe", token=False)[0], 401)
        status, _, _ = self.call("GET", "/api/describe", headers={"Authorization": "Bearer wrong"})
        self.assertEqual(status, 401)
        self.assertEqual(self.call("GET", "/api/describe")[0], 200)

    def test_a_host_that_is_not_loopback_is_refused(self):
        self.assertEqual(self.call("GET", "/", token=False, host="evil.example:80")[0], 421)
        self.assertEqual(self.call("GET", "/api/describe", host="attacker.test")[0], 421)

    def test_a_write_must_be_json_from_this_page(self):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        c.request("POST", "/api/install", body="answers=x", headers={
            "Host": f"127.0.0.1:{self.port}", "Authorization": "Bearer " + "t" * 43,
            "Content-Type": "application/x-www-form-urlencoded"})
        self.assertEqual(c.getresponse().status, 403)
        c.close()
        status, _, _ = self.call("POST", "/api/validate", {"answers": {}}, headers={"Origin": "http://evil.example"})
        self.assertEqual(status, 403)

    def test_an_install_runs_once_and_its_key_is_shown_once(self):
        status, _, body = self.call("POST", "/api/install", {"answers": good_answers(OPERATOR="J"), "password": "x"})
        self.assertEqual(status, 422)
        self.assertTrue(json.loads(body)["problems"])
        status, _, _ = self.call("POST", "/api/install", {"answers": good_answers(), "password": "a long password!"})
        self.assertEqual(status, 202)
        self.assertEqual(self.call("POST", "/api/install", {"answers": good_answers(), "password": "a long password!"})[0], 409)
        for _ in range(200):
            state = json.loads(self.call("GET", "/api/run?since=0")[2])
            if state["state"] != "running":
                break
            time.sleep(0.05)
        self.assertEqual(state["state"], "done")
        self.assertEqual([e["event"] for e in state["events"]], ["step-start", "step-done", "step-start", "step-done"])
        self.assertNotIn("otpauth", json.dumps(state))
        self.assertTrue(state["secret_waiting"])
        status, _, body = self.call("POST", "/api/secret", {})
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["key"], "JBSW Y3DP EHPK 3PXP")
        self.assertEqual(self.call("POST", "/api/secret", {})[0], 410)

    def test_a_service_log_only_of_this_install(self):
        self.assertEqual(self.call("GET", "/api/logs?service=gateway")[0], 404, "no install: no services")
        self.w.catalogue = dict(CATALOGUE, install={"status": "complete", "operator": "j.smith", "profile": "legal",
                                                    "services": [{"name": "gateway", "state": "running"}]})
        status, _, body = self.call("GET", "/api/logs?service=gateway")
        self.assertEqual(status, 200)
        self.assertIn("ledger verified", json.loads(body)["log"])
        self.assertEqual(self.call("GET", "/api/logs?service=gateway;id")[0], 404)
        self.assertEqual(self.call("GET", "/api/logs?service=gateway", token=False)[0], 401)

    def test_a_firewall_change_is_kept_here_only_on_a_users_own_computer(self):
        self.assertEqual(self.call("POST", "/api/harden-confirm", {})[0], 409, "a server needs a new SSH session")
        self.w.catalogue = dict(CATALOGUE, hosted="wsl")
        self.assertEqual(self.call("POST", "/api/harden-confirm", {}, token=False)[0], 401)
        status, _, body = self.call("POST", "/api/harden-confirm", {})
        self.assertEqual((status, json.loads(body)), (200, {"kept": True}))
        os.environ["FAKE_CONFIRM"] = "1"
        self.addCleanup(os.environ.pop, "FAKE_CONFIRM", None)
        self.assertEqual(self.call("POST", "/api/harden-confirm", {})[0], 409)

    def test_embedded_prints_one_json_line_that_opens_the_wizard(self):
        design = os.path.join(os.path.dirname(os.path.dirname(HERE)), "ui", "design-system", "src")
        proc = subprocess.Popen([sys.executable, "-I", os.path.join(HERE, "wizard.py"), "--installer", self.installer,
                                 "--design", design, "--embedded"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.addCleanup(proc.stdout.close)
        self.addCleanup(proc.kill)
        said = json.loads(proc.stdout.readline())
        self.assertEqual(said["event"], "wizard")
        base, _, token = said["url"].partition("/#")
        self.assertEqual(base, f"http://127.0.0.1:{said['port']}")
        c = http.client.HTTPConnection("127.0.0.1", said["port"], timeout=10)
        c.request("POST", "/api/close", body="{}", headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"})
        self.assertEqual(c.getresponse().status, 200)
        c.close()
        self.assertEqual(proc.wait(timeout=10), 0)
        self.assertEqual(proc.stdout.read(), b"", "nothing but that line")

    def test_the_full_report(self):
        status, _, body = self.call("POST", "/api/report", {})
        self.assertEqual(status, 200)
        self.assertTrue(json.loads(body)["path"].endswith("host-report-x.md"))

    def test_an_idle_wizard_stops_but_never_mid_install(self):
        self.w.last_request = time.time() - wizard.IDLE_SECONDS - 1
        self.assertTrue(self.w.idle())
        self.w.run = engine.Run(self.eng, good_answers(), "a long password!")
        self.w.run.state = "running"
        self.assertFalse(self.w.idle())


@unittest.skipUnless(sys.platform.startswith("linux"), "the terminal UI is tested in a Linux pseudo-terminal")
class Tui(Fixture):
    """The terminal UI, driven by keys in a pseudo-terminal, from Welcome to Installed."""

    def test_every_screen_to_an_install_and_the_key_once(self):
        import fcntl
        import pty
        import select
        import struct
        import subprocess
        import termios
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 50, 120, 0, 0))
        env = dict(os.environ, TERM="xterm-256color", ESCDELAY="25")
        proc = subprocess.Popen([sys.executable, "-I", os.path.join(HERE, "tui.py"), "--installer", self.installer],
                                stdin=slave, stdout=slave, stderr=slave, env=env, close_fds=True)
        os.close(slave)
        seen = []

        def wait_for(until, timeout=15.0):
            end = time.time() + timeout
            while time.time() < end:
                r, _, _ = select.select([master], [], [], 0.2)
                if r:
                    try:
                        seen.append(os.read(master, 65536).decode(errors="replace"))
                    except OSError:
                        break
                if until in "".join(seen)[-200000:]:
                    return True
            return False

        def keys(*seq):
            for s in seq:
                os.write(master, s.encode())
                time.sleep(0.15)

        nxt, tab, enter = "\x0e", "\t", "\r"
        try:
            self.assertTrue(wait_for("Install Midgard on this server"))
            keys(nxt)                                  # Welcome: Start
            self.assertTrue(wait_for("SERVER CHECK"))
            keys(nxt)                                  # The server: Continue
            self.assertTrue(wait_for("What will you use Midgard for?"))
            keys(enter, nxt)                           # Use: Legal, Continue
            self.assertTrue(wait_for("Products"))
            keys(nxt, nxt, nxt)                        # Products, AI and console, Data
            self.assertTrue(wait_for("THE FIRST USER"))
            keys("j.smith", tab, "a long password!", tab, "a long password!", tab, "a.jones", tab, "b.patel", nxt)
            self.assertTrue(wait_for("cannot apply"), "the Hardening screen, with the blocked module")
            keys(nxt)                                  # Hardening: Continue
            self.assertTrue(wait_for("Install folder"))
            keys(nxt)                                  # Review: Install
            self.assertTrue(wait_for("SET UP THE AUTHENTICATOR APP NOW"), "the key screen")
            self.assertTrue(wait_for("JBSW Y3DP EHPK 3PXP"))
            keys(enter)
            self.assertTrue(wait_for("Installed."), "the install's end")
            keys(enter)                                # Close
            proc.wait(timeout=15)
        finally:
            if proc.poll() is None:
                proc.kill()
            os.close(master)
        self.assertEqual(proc.returncode, 0, "".join(seen)[-2000:])
        out = read(self.seen).split("\n")
        self.assertEqual(out[3], "a long password!")
        self.assertIn("PROFILE=legal", out)
        self.assertIn("HARDEN=kernel", out, "the ready module, on by default, reaches the answers")


class Pages(unittest.TestCase):
    """The pages hold no inline script or style, which the CSP would refuse."""

    def test_no_inline_script_or_style(self):
        html = open(os.path.join(HERE, "wizard", "index.html"), encoding="utf-8").read()
        self.assertNotRegex(html, r"<script(?![^>]*\bsrc=)[^>]*>")
        self.assertNotIn("<style", html)
        self.assertNotRegex(html, r"\son[a-z]+=")
        self.assertNotRegex(html, r'\sstyle="')

    def test_data_never_goes_in_as_html(self):
        js = open(os.path.join(HERE, "wizard", "wizard.js"), encoding="utf-8").read()
        for sink in ("innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval("):
            self.assertNotIn(sink, js)


if __name__ == "__main__":
    unittest.main(verbosity=1)
