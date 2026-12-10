"""Tests for history.py: the chained record of installer runs.

A stand-in for `logger` and `journalctl` plays the system journal, so the anchor is
tested too. Everything happens in a temporary folder.

    python3 -I deploy/installer/test_history.py            [RC-33] [NFR-AUD-1]
"""

import datetime as dt
import json
import os
import shutil
import stat
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import history  # noqa: E402


class Journal:
    """logger appends; journalctl -o cat prints what was appended. None: no journal."""

    def __init__(self, readable=True):
        self.lines = []
        self.readable = readable

    def __call__(self, args):
        if args[0] == "logger":
            self.lines.append(args[-1])
            return ""
        if args[0] == "journalctl":
            return "\n".join(self.lines) + "\n" if self.readable else None
        return None


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.dir = os.path.join(self.tmp, "history")
        self.journal = Journal()
        self.t = dt.datetime(2026, 12, 10, 9, 0, tzinfo=dt.timezone.utc)

    def add(self, action="install", result="ok", **kw):
        self.t += dt.timedelta(minutes=5)
        return history.record(self.dir, action, result, now=self.t, runner=self.journal, **kw)

    def check(self):
        return history.verify(self.dir, runner=self.journal)


class Chain(Base):
    def test_a_whole_history_holds(self):
        for a in ("install", "repair", "upgrade"):
            self.add(a)
        v = self.check()
        self.assertTrue(v["ok"], v["problems"])
        self.assertTrue(v["anchored"])
        self.assertEqual([r["action"] for r in v["records"]], ["install", "repair", "upgrade"])
        self.assertEqual([r["seq"] for r in v["records"]], [1, 2, 3])

    def test_records_are_root_only(self):
        path = self.add()
        self.assertEqual(stat.S_IMODE(os.stat(self.dir).st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(os.stat(path).st_mode), 0o600)

    def test_an_altered_record_breaks_the_chain_after_it(self):
        first = self.add()
        self.add("repair")
        with open(first) as f:
            body = json.load(f)
        body["result"] = "failed"
        with open(first, "w") as f:
            json.dump(body, f, indent=2)
        v = self.check()
        self.assertFalse(v["ok"])
        self.assertTrue(any("altered or removed" in p for p in v["problems"]), v["problems"])

    def test_a_removed_record_shows(self):
        self.add()
        middle = self.add("repair")
        self.add("upgrade")
        os.remove(middle)
        v = self.check()
        self.assertFalse(v["ok"])
        self.assertTrue(any("missing" in p for p in v["problems"]), v["problems"])

    def test_the_newest_record_is_held_by_the_journal(self):
        self.add()
        last = self.add("upgrade")
        with open(last) as f:
            body = json.load(f)
        body["user"] = "someone-else"
        with open(last, "w") as f:
            json.dump(body, f, indent=2)
        v = self.check()
        self.assertFalse(v["ok"])
        self.assertTrue(any("system journal" in p for p in v["problems"]), v["problems"])

    def test_without_a_journal_the_chain_still_holds(self):
        self.add()
        self.add("repair")
        self.journal.readable = False
        v = self.check()
        self.assertTrue(v["ok"])
        self.assertFalse(v["anchored"])

    def test_another_install_s_journal_lines_are_not_this_history(self):
        self.add()
        self.journal.lines.append("history chain=0123456789abcdef 0001-x-install.json sha256=" + "a" * 64)
        self.assertTrue(self.check()["ok"])


class Content(Base):
    def test_a_record_keeps_choices_steps_and_no_secret(self):
        state = os.path.join(self.tmp, "install.env")
        with open(state, "w") as f:
            f.write('PROFILE="legal"\nCOMPONENTS="forge mimir"\nSOURCE_COMMIT="release-0.1.0-rc.5"\nSECRET="no"\n')
        events = os.path.join(self.tmp, "events.jsonl")
        lines = [
            {"event": "step-start", "title": "Backing up", "time": "t1"},
            {"event": "step-done", "title": "Backing up", "seconds": 9},
            {"event": "step-start", "title": "Starting 3 services", "time": "t2"},
            {"event": "step-failed", "title": "Starting 3 services", "seconds": 40, "status": 1},
            {"event": "harden-pending", "modules": "ssh", "until": "t3"},
        ]
        with open(events, "w") as f:
            f.write("\n".join(json.dumps(x) for x in lines) + "\ntorn line {")
        path = self.add("upgrade", "failed", events=events, state=state,
                        source_from="release-0.1.0-rc.4", source_to="release-0.1.0-rc.5")
        with open(path) as f:
            body = json.load(f)
        self.assertEqual(body["choices"], {"PROFILE": "legal", "COMPONENTS": "forge mimir",
                                           "SOURCE_COMMIT": "release-0.1.0-rc.5"})
        self.assertEqual([(s["title"], s["result"]) for s in body["steps"]],
                         [("Backing up", "ok"), ("Starting 3 services", "failed"),
                          ("Hardening waits for confirmation: ssh", "waiting")])
        v = self.check()
        self.assertEqual(v["records"][0]["failed_step"], "Starting 3 services")
        self.assertEqual((v["records"][0]["from"], v["records"][0]["to"]), ("release-0.1.0-rc.4", "release-0.1.0-rc.5"))

    def test_an_empty_history(self):
        v = self.check()
        self.assertTrue(v["ok"])
        self.assertEqual(v["records"], [])


if __name__ == "__main__":
    unittest.main(verbosity=1)
