"""The installer's engine as the browser wizard and the terminal UI see it.

Neither face installs anything itself. Each reads `mg-install describe`, gathers a set of
answers, checks them here, and starts `mg-install --answers`, then follows the events it
writes to MG_EVENTS. This module is what they share:

  describe()   the catalogue: the server, its checks, the profiles, products and feeds
  defaults()   a profile's recommended answers
  validate()   the problems with a set of answers, in words for the screen
  Run          one install: the answers and the first user's password written to files
               only root can read, in a private folder removed when the run ends; the
               engine's events; its output, with the authenticator key taken out of it
               in memory and offered once (take_secret), never written down

Standard library only, Python 3.8 or later, as the host checks. [RC-33] [NFR-SEC-1]
"""

import json
import os
import re
import shutil
import subprocess
import tempfile
import threading
import time
from typing import Dict, List, Optional, Tuple
from urllib.parse import parse_qs, unquote, urlsplit

NAME = re.compile(r"^[a-z][a-z0-9._-]{1,31}$")
EMAIL = re.compile(r"^[^@\s]+@[^@\s]+\.[^@\s]+$")
YES_NO = ("yes", "no")
# Set by the run itself, never by a face.
ENGINE_KEYS = ("OPERATOR_PASSWORD_FILE", "CONFIRM")
TRANSCRIPT_LINES = 400


class EngineError(Exception):
    """mg-install could not describe the server."""


class Engine:
    def __init__(self, installer: str, release: Optional[str] = None):
        self.installer = installer
        self.release = release

    def command(self, *args: str) -> List[str]:
        cmd = ["bash", self.installer]
        if self.release:
            cmd += ["--release", self.release]
        return cmd + list(args)

    def describe(self, timeout: int = 180) -> dict:
        done = subprocess.run(self.command("describe"), stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              timeout=timeout, check=False)
        if done.returncode != 0:
            raise EngineError(done.stderr.decode(errors="replace").strip()[-400:] or
                              f"mg-install describe exited with {done.returncode}")
        try:
            return json.loads(done.stdout.decode())
        except ValueError as e:
            raise EngineError(f"mg-install describe did not print JSON: {e}") from e

    def logs(self, service: str, timeout: int = 60) -> str:
        """The last lines of one service's log (mg-install logs --no-follow)."""
        done = subprocess.run(self.command("logs", "--no-follow", service), stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout, check=False)
        return strip_ansi(done.stdout.decode(errors="replace"))[-60000:]

    def harden_confirm(self, timeout: int = 120) -> Tuple[bool, str]:
        """Keep a pending firewall change (mg-install harden --confirm): kept or not, and its words."""
        # Not through --release: the change and its journal are the host's, not the release's.
        done = subprocess.run(["bash", self.installer, "harden", "--confirm"], stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout, check=False)
        return done.returncode == 0, strip_ansi(done.stdout.decode(errors="replace")).strip()[-600:]

    def report(self, timeout: int = 900) -> dict:
        """Every host check, the slow ones too, written where `check --report` writes it."""
        done = subprocess.run(self.command("check", "--report"), stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              timeout=timeout, check=False)
        text = strip_ansi(done.stdout.decode(errors="replace"))
        found = re.search(r"The report: (\S+\.md)", text)
        report: dict = {"ok": done.returncode == 0, "output": text[-4000:], "path": None, "report": None}
        if found:
            report["path"] = found.group(1)
            try:
                with open(found.group(1)[:-3] + ".json", encoding="utf-8") as f:
                    report["report"] = json.load(f)
            except (OSError, ValueError):
                pass
        return report


def strip_ansi(text: str) -> str:
    return re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", text)


def profile(catalogue: dict, pid: str) -> Optional[dict]:
    return next((p for p in catalogue.get("profiles", []) if p["id"] == pid), None)


def defaults(catalogue: dict, pid: str) -> Dict[str, str]:
    """A profile's recommendations, as answers."""
    p = profile(catalogue, pid) or {}
    return {
        "INSTALL_DIR": catalogue.get("default_dir") or "/opt/midgard",
        "PROFILE": pid,
        "COMPONENTS": " ".join(p.get("components", [])),
        "MODEL": p.get("model") or "granite",
        "CONSOLE": "yes",
        "OPERATOR": "",
        "OPERATOR_TOTP": "yes",
        "ADMIN_1": "",
        "ADMIN_2": "",
        "SECURITY_OFFICER": "",
        "FEEDS": " ".join(p.get("feeds", [])),
        "INSTALL_DOCKER": "no" if catalogue.get("server", {}).get("docker") else "yes",
        "INSTALL_PYTHON": "no",
        "HOST_CHECKS_REVIEWED": "no",
        # Every hardening module that has something to do, on; the owner switches off any.
        "HARDEN": " ".join(h["id"] for h in (catalogue.get("hardening") or []) if h.get("status") == "ready"),
        "HARDEN_REBOOT_TIME": "",
        "RESTORE_ON_FAILURE": "yes",
        "TWO_PERSON_APPROVALS": p.get("two_person") or "no",
    }


def host_failures(catalogue: dict) -> List[dict]:
    """The quick host checks that failed: the install stops on them unless reviewed."""
    host = catalogue.get("host") or {}
    return [c for c in host.get("checks", []) if c.get("status") == "fail"]


def needs_password(catalogue: dict, answers: Dict[str, str]) -> bool:
    """A new first user needs one; re-running an install whose user is enrolled does not."""
    install = catalogue.get("install") or {}
    return not (install.get("status") and install.get("operator") == answers.get("OPERATOR"))


def publish_problems(answers: Dict[str, str]) -> List[str]:
    """Publishing on a domain (optional): the PUBLISH_* answers, as publish.py takes them."""
    domain = answers.get("PUBLISH_DOMAIN", "")
    others = [k for k in ("PUBLISH_CERTIFICATE", "PUBLISH_CERT_FILE", "PUBLISH_KEY_FILE", "PUBLISH_EMAIL",
                          "PUBLISH_ACME_TOS", "PUBLISH_MICROSOFT") if answers.get(k)]
    if not domain:
        return [f"{others[0]} is set, but no domain to publish on (PUBLISH_DOMAIN)."] if others else []
    import publish   # here, so the faces start without it  # noqa: E402
    problems = []
    try:
        publish.check_domain(domain)
    except publish.PublishError as e:
        problems.append(str(e))
    cert = answers.get("PUBLISH_CERTIFICATE") or "letsencrypt"
    if cert == "letsencrypt":
        if answers.get("PUBLISH_ACME_TOS") != "yes":
            problems.append("A Let's Encrypt certificate needs you to accept Let's Encrypt's subscriber agreement.")
        if answers.get("PUBLISH_EMAIL") and not EMAIL.match(answers["PUBLISH_EMAIL"]):
            problems.append("The email for Let's Encrypt is not an email address.")
    elif cert == "own":
        if not answers.get("PUBLISH_CERT_FILE") or not answers.get("PUBLISH_KEY_FILE"):
            problems.append("Your own certificate needs its file (with the chain) and its private key's file.")
    else:
        problems.append("The certificate is letsencrypt or own.")
    return problems


def validate(catalogue: dict, answers: Dict[str, str], password: Optional[str]) -> List[str]:
    """The problems with these answers, each a sentence for the screen. Empty is good."""
    problems: List[str] = []
    allowed = set(catalogue.get("answer_keys", [])) - set(ENGINE_KEYS)
    for key, value in answers.items():
        if key not in allowed:
            problems.append(f"{key} is not something the installer asks.")
        elif not isinstance(value, str) or "\n" in value or "\r" in value or "#" in value:
            problems.append(f"{key} must be one line of text, without #.")
    if problems:
        return problems
    p = profile(catalogue, answers.get("PROFILE", ""))
    if not p:
        return ["Choose what Midgard will be used for."]
    products = {c["id"] for c in catalogue.get("components", [])}
    chosen = answers.get("COMPONENTS", "").split()
    for c in chosen:
        if c not in products:
            problems.append(f"{c} is not a Midgard product.")
    families = {f["id"] for f in catalogue.get("feed_families", [])}
    for f in answers.get("FEEDS", "").split():
        if f not in families:
            problems.append(f"{f} is not a feed family.")
    if answers.get("FEEDS", "").split() and "heimdall" not in chosen:
        problems.append("Feeds are replayed into Heimdall: add Heimdall, or choose no feeds.")
    for key in ("CONSOLE", "OPERATOR_TOTP", "INSTALL_DOCKER", "INSTALL_PYTHON", "HOST_CHECKS_REVIEWED", "RESTORE_ON_FAILURE",
                "TWO_PERSON_APPROVALS", "POLICY_UPDATES", "PUBLISH_MICROSOFT"):
        if answers.get(key, "no") not in YES_NO:
            problems.append(f"{key} must be yes or no.")
    if answers.get("MODEL", "granite") not in ("granite", "reference"):
        problems.append("The model is granite or reference.")
    modules = {h["id"]: h for h in (catalogue.get("hardening") or [])}
    for m in answers.get("HARDEN", "").split():
        if m not in modules:
            problems.append(f"{m} is not a hardening module.")
        elif modules[m].get("status") == "blocked":
            problems.append(f"{modules[m]['title']} cannot be applied: {modules[m]['why']}")
    if answers.get("HARDEN_REBOOT_TIME") and not re.fullmatch(r"([01]\d|2[0-3]):[0-5]\d", answers["HARDEN_REBOOT_TIME"]):
        problems.append("The reboot window is a time of day like 03:30.")
    problems += publish_problems(answers)
    if answers.get("FRESH", "") not in ("", "DELETE"):
        problems.append("FRESH is DELETE or nothing.")
    for key in ("INSTALL_DIR", "SAMPLES_ZIP", "MODEL_FILE", "BACKUP_DIR", "PUBLISH_CERT_FILE", "PUBLISH_KEY_FILE"):
        value = answers.get(key, "")
        if value and (not value.startswith("/") or ".." in value.split("/")):
            problems.append(f"{key} must be an absolute path without '..'.")
    if not answers.get("INSTALL_DIR"):
        problems.append("Choose the install folder.")
    operator = answers.get("OPERATOR", "")
    if not NAME.match(operator):
        problems.append("The first user's name is 2 to 32 characters: lower-case letters, digits, '.', '_' "
                        "or '-', starting with a letter.")
    if p.get("totp") == "required" and answers.get("OPERATOR_TOTP", "yes") != "yes":
        problems.append(f"{p['title']} requires an authenticator code for every user.")
    if int(p.get("admins") or 0) >= 2:
        admins = [answers.get("ADMIN_1", ""), answers.get("ADMIN_2", "")]
        for i, a in enumerate(admins, 1):
            if not NAME.match(a):
                problems.append(f"Administrator {i} needs a name like the first user's.")
        if admins[0] and admins[0] == admins[1]:
            problems.append("The two administrators must be two different people.")
        if operator and operator in admins:
            problems.append("The first user and the administrators must be different people.")
        officer = answers.get("SECURITY_OFFICER", "")
        if officer and not NAME.match(officer):
            problems.append("The security officer needs a name like the first user's, or none.")
        if officer and officer in admins + [operator]:
            problems.append("The security officer must be someone other than the first user and the administrators.")
    if needs_password(catalogue, answers):
        if password is None or len(password) < 12:
            problems.append("The first user's password needs at least 12 characters.")
        elif "\n" in password or "\r" in password:
            problems.append("The password must be one line.")
    if host_failures(catalogue) and answers.get("HOST_CHECKS_REVIEWED") != "yes":
        problems.append("A host check failed: read it, and confirm you have looked into it, before installing.")
    server = catalogue.get("server", {})
    if not server.get("docker") and answers.get("INSTALL_DOCKER") != "yes":
        problems.append("Docker is not installed: let the installer install it, or install Docker 24 or later first.")
    return problems


def write_private(path: str, text: str) -> None:
    """A new file only its owner can read or write; never follows or replaces a link."""
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        f.write(text)


def answers_text(answers: Dict[str, str], password_file: Optional[str]) -> str:
    lines = ["# Written by the installer's wizard for this run, and deleted after it."]
    for key in sorted(answers):
        if answers[key] != "" or key in ("COMPONENTS", "FEEDS"):
            lines.append(f"{key}={answers[key]}")
    if password_file:
        lines.append(f"OPERATOR_PASSWORD_FILE={password_file}")
    lines.append("CONFIRM=yes")
    return "\n".join(lines) + "\n"


def secret_of(uri: str) -> Dict[str, str]:
    """The account and key of an otpauth:// URI, for typing in."""
    parts = urlsplit(uri)
    key = parse_qs(parts.query).get("secret", [""])[0]
    account = unquote(parts.path.rsplit("/", 1)[-1])
    return {"uri": uri, "key": " ".join(key[i:i + 4] for i in range(0, len(key), 4)), "account": account}


class Run:
    """One install. Start it with start(); read it with events(), transcript(), state."""

    def __init__(self, engine: Engine, answers: Dict[str, str], password: Optional[str]):
        self.engine = engine
        self.answers = dict(answers)
        self._password = password
        self.dir = ""
        self.state = "new"          # new, running, done, failed
        self.returncode: Optional[int] = None
        self.started = 0.0
        # Authenticator keys not yet shown: the first user's, then each administrator's.
        self._secrets: List[Dict[str, str]] = []
        self._lines: List[str] = []
        self._lock = threading.Lock()
        self._proc: Optional[subprocess.Popen] = None

    def start(self) -> None:
        self.dir = tempfile.mkdtemp(prefix="mg-install-run-")
        os.chmod(self.dir, 0o700)
        password_file = None
        if self._password is not None:
            password_file = os.path.join(self.dir, "operator.pw")
            write_private(password_file, self._password + "\n")
        self._password = None
        answers_file = os.path.join(self.dir, "answers")
        write_private(answers_file, answers_text(self.answers, password_file))
        self.events_file = os.path.join(self.dir, "events.jsonl")
        write_private(self.events_file, "")
        env = dict(os.environ, MG_EVENTS=self.events_file, TERM="dumb")
        self._proc = subprocess.Popen(self.engine.command("--answers", answers_file),
                                      stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                      stderr=subprocess.STDOUT, env=env)
        self.state = "running"
        self.started = time.time()
        threading.Thread(target=self._follow, daemon=True).start()

    def _follow(self) -> None:
        assert self._proc and self._proc.stdout
        for raw in self._proc.stdout:
            line = strip_ansi(raw.decode(errors="replace").rstrip("\n"))
            found = re.search(r"otpauth://\S+", line)
            if found:
                with self._lock:
                    self._secrets.append(secret_of(found.group(0)))
                continue
            if line.strip().startswith("Key (type it in)"):
                continue
            with self._lock:
                self._lines.append(line)
                del self._lines[:-TRANSCRIPT_LINES]
        self._proc.stdout.close()
        self.returncode = self._proc.wait()
        self.state = "done" if self.returncode == 0 else "failed"
        # The events are copied before the folder with the password goes.
        try:
            with open(self.events_file, encoding="utf-8") as f:
                self._final_events = f.read()
        except OSError:
            self._final_events = ""
        shutil.rmtree(self.dir, ignore_errors=True)

    def events(self, since: int = 0) -> List[dict]:
        """The engine's events from number `since` on; a torn last line waits for the next read."""
        text = getattr(self, "_final_events", None)
        if text is None:
            try:
                with open(self.events_file, encoding="utf-8") as f:
                    text = f.read()
            except OSError:
                text = ""
        out = []
        for line in text.split("\n")[since:]:
            try:
                out.append(json.loads(line))
            except ValueError:
                break
        return out

    def transcript(self, last: int = 60) -> List[str]:
        with self._lock:
            return self._lines[-last:]

    def secret_waiting(self) -> bool:
        with self._lock:
            return bool(self._secrets)

    def take_secret(self) -> Optional[Dict[str, str]]:
        """The next authenticator key, once: after this it is gone from memory too."""
        with self._lock:
            return self._secrets.pop(0) if self._secrets else None

    def stop(self) -> None:
        if self._proc and self._proc.poll() is None:
            self._proc.terminate()
