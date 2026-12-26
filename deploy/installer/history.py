"""The install history: one record per installer run, chained so a change shows.

`mg-install` writes a record when an install, repair, upgrade or restore ends, whether
it worked or not: when, who (the sudo user), what it was, the release or commit it
went from and to, the choices (install.env: never a secret), each step with its result
and time, and anything hardening left waiting. Records live in INSTALL_DIR/history,
root's only, as NNNN-<time>-<action>.json.

Each record carries the SHA-256 of the one before it, so an altered or removed record
breaks the chain at that point. The newest record has nothing after it to vouch for
it, so each record's hash also goes to the system journal (`logger -t midgard-install`),
a store the history folder does not hold; `verify` checks both.

    history.py record --dir DIR --action A --result ok|failed [--events F] [--state F]
                      [--from X] [--to Y] [--note TEXT]
    history.py list --dir DIR [--json]           every record, and whether the chain holds

Standard library only, Python 3.8 or later. [RC-33] [NFR-AUD-1]
"""

import argparse
import datetime as dt
import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
from typing import Callable, Dict, List, Optional

TAG = "midgard-install"
NAME = re.compile(r"^(\d{4})-[0-9TZ]+-[a-z]+\.json$")
# Keys of install.env a record keeps. install.env holds no secret, and this list is
# what a record may say about the choices.
CHOICES = ("INSTALL_DIR", "PROFILE", "COMPONENTS", "MODEL", "CONSOLE", "SAMPLES_ZIP", "FEEDS",
           "OPERATOR", "OPERATOR_TOTP", "ADMIN_1", "ADMIN_2", "SECURITY_OFFICER", "STATUS", "SOURCE_COMMIT", "INSTALLED_AT")


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def records(folder: str) -> List[str]:
    try:
        return sorted(n for n in os.listdir(folder) if NAME.match(n))
    except FileNotFoundError:
        return []


def read_state(path: Optional[str]) -> Dict[str, str]:
    out: Dict[str, str] = {}
    if not path:
        return out
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                m = re.match(r'^([A-Z_0-9]+)="(.*)"$', line.strip())
                if m and m.group(1) in CHOICES:
                    out[m.group(1)] = m.group(2)
    except OSError:
        pass
    return out


def read_steps(path: Optional[str]) -> List[dict]:
    """The steps of a run, from its MG_EVENTS file: title, result, seconds."""
    steps: List[dict] = []
    extra: List[dict] = []
    if not path:
        return steps
    try:
        with open(path, encoding="utf-8") as f:
            lines = f.read().splitlines()
    except OSError:
        return steps
    for line in lines:
        try:
            e = json.loads(line)
        except ValueError:
            continue
        kind = e.get("event")
        if kind == "step-start":
            steps.append({"title": e.get("title", ""), "result": "started", "time": e.get("time")})
        elif kind in ("step-done", "step-failed"):
            for s in reversed(steps):
                if s["title"] == e.get("title") and s["result"] == "started":
                    s["result"] = "ok" if kind == "step-done" else "failed"
                    s["seconds"] = e.get("seconds")
                    break
        elif kind == "harden-pending":
            extra.append({"title": f"Hardening waits for confirmation: {e.get('modules')}", "result": "waiting",
                          "time": e.get("time")})
    return steps + extra


def journal_hashes(chain: str, runner: Optional[Callable[[List[str]], Optional[str]]] = None) -> Optional[List[str]]:
    """The hashes the system journal holds for this history (its chain id: a purged
    install's history is another chain), or None when the journal cannot be read."""
    run = runner or _run
    out = run(["journalctl", "-q", "-t", TAG, "-o", "cat", "--no-pager"])
    if out is None:
        return None
    return re.findall(rf"chain={re.escape(chain)} \S+ sha256=([0-9a-f]{{64}})", out)


def _run(args: List[str]) -> Optional[str]:
    if not shutil.which(args[0]):
        return None
    try:
        done = subprocess.run(args, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return done.stdout if done.returncode == 0 else None


def record(folder: str, action: str, result: str, events: Optional[str] = None, state: Optional[str] = None,
           source_from: str = "", source_to: str = "", note: str = "", now: Optional[dt.datetime] = None,
           runner: Optional[Callable[[List[str]], Optional[str]]] = None) -> str:
    os.makedirs(folder, mode=0o700, exist_ok=True)
    os.chmod(folder, 0o700)
    existing = records(folder)
    prev = None
    chain = os.urandom(8).hex()
    if existing:
        with open(os.path.join(folder, existing[-1]), "rb") as f:
            prev = sha256(f.read())
        try:
            with open(os.path.join(folder, existing[0]), encoding="utf-8") as f:
                chain = json.load(f).get("chain") or chain
        except (OSError, ValueError):
            pass
    seq = int(NAME.match(existing[-1]).group(1)) + 1 if existing else 1
    when = now or dt.datetime.now(dt.timezone.utc)
    body = {
        "seq": seq, "chain": chain, "previous_sha256": prev, "time": when.isoformat(timespec="seconds"),
        "user": os.environ.get("SUDO_USER") or "root", "host": socket.gethostname(),
        "action": action, "result": result, "from": source_from or None, "to": source_to or None,
        "choices": read_state(state), "steps": read_steps(events), "note": note or None,
    }
    data = (json.dumps(body, indent=2) + "\n").encode()
    name = f"{seq:04d}-{when.strftime('%Y%m%dT%H%M%SZ')}-{action}.json"
    path = os.path.join(folder, name)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(data)
    (runner or _run)(["logger", "-t", TAG, f"history chain={chain} {name} sha256={sha256(data)}"])
    return path


def verify(folder: str, runner: Optional[Callable[[List[str]], Optional[str]]] = None) -> dict:
    """Every record, and every way the chain does not hold."""
    names = records(folder)
    problems: List[str] = []
    out: List[dict] = []
    prev = None
    expected = 1
    hashes: List[str] = []
    chain = ""
    for name in names:
        with open(os.path.join(folder, name), "rb") as f:
            data = f.read()
        digest = sha256(data)
        hashes.append(digest)
        seq = int(NAME.match(name).group(1))
        try:
            body = json.loads(data)
        except ValueError:
            problems.append(f"{name} is not a readable record.")
            prev, expected = digest, seq + 1
            continue
        chain = chain or body.get("chain") or ""
        if seq != expected:
            problems.append(f"Record(s) {expected:04d} to {seq - 1:04d} are missing before {name}.")
        if body.get("previous_sha256") != prev:
            problems.append(f"{name} does not follow the record before it: that one was altered or removed.")
        if body.get("seq") != seq:
            problems.append(f"{name} says it is record {body.get('seq')}.")
        out.append({"name": name, "seq": seq, "time": body.get("time"), "user": body.get("user"),
                    "action": body.get("action"), "result": body.get("result"), "from": body.get("from"),
                    "to": body.get("to"), "steps": len(body.get("steps") or []),
                    "failed_step": next((s["title"] for s in body.get("steps") or [] if s.get("result") == "failed"), None),
                    "sha256": digest})
        prev, expected = digest, seq + 1
    anchored = journal_hashes(chain, runner) if chain else None
    if anchored:
        known = set(anchored)
        for r in out:
            if r["sha256"] not in known:
                problems.append(f"{r['name']} is not the record the system journal saw written: it was altered.")
        gone = len(known - set(hashes))
        if gone:
            problems.append(f"The system journal saw {gone} record(s) of this history written that are no longer in it.")
    return {"ok": not problems, "records": out, "problems": problems,
            "anchored": anchored is not None and bool(anchored)}


def main(argv: List[str]) -> int:
    ap = argparse.ArgumentParser(description="The Midgard install history.")
    ap.add_argument("command", choices=["record", "list"])
    ap.add_argument("--dir", required=True)
    ap.add_argument("--action", default="install")
    ap.add_argument("--result", default="ok")
    ap.add_argument("--events")
    ap.add_argument("--state")
    ap.add_argument("--from", dest="source_from", default="")
    ap.add_argument("--to", dest="source_to", default="")
    ap.add_argument("--note", default="")
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args(argv[1:])
    if args.command == "record":
        print(record(args.dir, args.action, args.result, args.events, args.state, args.source_from,
                     args.source_to, args.note))
        return 0
    v = verify(args.dir)
    if args.json:
        print(json.dumps(v))
        return 0 if v["ok"] else 1
    if not v["records"]:
        print("No installer run has been recorded yet.")
    for r in v["records"]:
        span = f" {r['from']} → {r['to']}" if r["from"] and r["to"] and r["from"] != r["to"] else (f" {r['to']}" if r["to"] else "")
        fail = f" (stopped at: {r['failed_step']})" if r["failed_step"] else ""
        print(f"{r['seq']:4d}  {r['time']}  {r['user']:<12} {r['action']:<8} {r['result']:<7}{span}{fail}")
    print()
    if v["ok"]:
        print("The history is whole: every record follows the one before it"
              + (", and matches the system journal." if v["anchored"] else "."))
    else:
        print("The history does NOT hold:")
        for p in v["problems"]:
            print("  - " + p)
    return 0 if v["ok"] else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
