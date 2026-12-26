"""The browser wizard's server: `sudo mg-install wizard`.

Serves the wizard's pages (deploy/installer/wizard/) and the design system's tokens and
fonts on 127.0.0.1, on a random port, and an API over the installer's engine (engine.py).
It prints a one-time link and the SSH tunnel command that reaches it from the owner's
computer. Nothing it serves is reachable from the network.

  - The link carries a 256-bit token in its fragment, which a browser never sends and so
    never reaches a log. The page sends it with every API call; any call without it is
    refused. The pages themselves hold nothing secret.
  - A request whose Host is not a loopback address is refused (DNS rebinding), and so is
    a write from another origin or one that is not JSON.
  - It runs one install, and stops 30 minutes after the last request it answered, but
    never while the install runs.
  - Every response forbids caching and framing; the pages run under a CSP that allows
    nothing but this origin, with no inline script or style.

Standard library only, Python 3.8 or later. [RC-33] [NFR-SEC-1]
"""

import argparse
import base64
import hmac
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Optional
from urllib.parse import parse_qs, urlsplit

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import engine  # noqa: E402  (beside this file; -I leaves the script's folder off the path)

IDLE_SECONDS = 30 * 60
MAX_BODY = 64 * 1024
LOOPBACK = re.compile(r"^(127\.0\.0\.1|localhost|\[::1\])(:\d{1,5})?$")
ASSET = re.compile(r"^[A-Za-z0-9_-]+\.(css|ttf|woff2|js|html|svg)$")
TYPES = {
    "html": "text/html; charset=utf-8", "css": "text/css; charset=utf-8",
    "js": "text/javascript; charset=utf-8", "ttf": "font/ttf", "woff2": "font/woff2",
    "svg": "image/svg+xml", "json": "application/json; charset=utf-8",
}
CSP = ("default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; "
       "img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; "
       "frame-ancestors 'none'")


class Wizard:
    """What the server knows: the token, the engine, the catalogue and the one run."""

    def __init__(self, eng: engine.Engine, pages: str, design: str, token: Optional[str] = None):
        self.engine = eng
        self.pages = pages
        self.design = design
        self.token = token or secrets.token_urlsafe(32)
        self.catalogue: Optional[dict] = None
        self.run: Optional[engine.Run] = None
        self.report: Optional[dict] = None
        self.last_request = time.time()
        self.lock = threading.Lock()

    def describe(self, refresh: bool = False) -> dict:
        with self.lock:
            if self.catalogue is None or refresh:
                self.catalogue = self.engine.describe()
            return self.catalogue

    def idle(self) -> bool:
        running = self.run is not None and self.run.state == "running"
        return not running and time.time() - self.last_request > IDLE_SECONDS


def qr_svg(text: str) -> Optional[str]:
    """The QR code of `text` as an SVG data URI, if qrencode is installed; in memory only."""
    if not shutil.which("qrencode"):
        return None
    done = subprocess.run(["qrencode", "-t", "SVG", "-m", "2", "-o", "-", text],
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=False)
    if done.returncode != 0:
        return None
    return "data:image/svg+xml;base64," + base64.b64encode(done.stdout).decode()


def make_handler(w: Wizard):
    class Handler(BaseHTTPRequestHandler):
        server_version = "mg-install-wizard"
        sys_version = ""

        def log_message(self, fmt, *args):  # paths only; the token is never in one
            sys.stderr.write("  wizard: %s %s\n" % (self.command, self.path.split("?")[0]))

        # ---- responses -------------------------------------------------------------
        def send(self, status: int, body: bytes, kind: str) -> None:
            self.send_response(status)
            self.send_header("Content-Type", TYPES.get(kind, kind))
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Security-Policy", CSP)
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("X-Frame-Options", "DENY")
            self.send_header("Referrer-Policy", "no-referrer")
            self.send_header("Cross-Origin-Opener-Policy", "same-origin")
            self.send_header("Cross-Origin-Resource-Policy", "same-origin")
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)

        def json(self, status: int, value) -> None:
            self.send(status, json.dumps(value).encode(), "json")

        def refuse(self, status: int, why: str) -> None:
            self.json(status, {"error": why})

        # ---- guards ------------------------------------------------------------------
        def loopback_host(self) -> bool:
            return bool(LOOPBACK.match(self.headers.get("Host", "")))

        def authorised(self) -> bool:
            given = self.headers.get("Authorization", "")
            return given.startswith("Bearer ") and hmac.compare_digest(given[7:].encode(), w.token.encode())

        def same_origin_json(self) -> bool:
            origin = self.headers.get("Origin")
            if origin is not None and origin != "http://" + self.headers.get("Host", ""):
                return False
            return self.headers.get("Content-Type", "").split(";")[0].strip() == "application/json"

        def body(self) -> Optional[dict]:
            try:
                n = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                return None
            if n < 0 or n > MAX_BODY:
                return None
            try:
                value = json.loads(self.rfile.read(n) or b"{}")
            except ValueError:
                return None
            return value if isinstance(value, dict) else None

        # ---- routes --------------------------------------------------------------------
        def do_HEAD(self):
            self.do_GET()

        def do_GET(self):
            w.last_request = time.time()
            if not self.loopback_host():
                return self.refuse(421, "This server answers on its loopback address only.")
            parts = urlsplit(self.path)
            path = parts.path
            if path in ("/", "/index.html"):
                return self.file(w.pages, "index.html")
            if path.startswith("/design/"):
                sub, _, name = path[len("/design/"):].partition("/")
                if sub in ("tokens", "fonts") and ASSET.match(name):
                    return self.file(os.path.join(w.design, sub), name)
                return self.refuse(404, "Not found.")
            if path.startswith("/api/"):
                if not self.authorised():
                    return self.refuse(401, "Open the wizard with the link the installer printed.")
                query = parse_qs(parts.query)
                if path == "/api/describe":
                    try:
                        return self.json(200, w.describe(refresh="refresh" in query))
                    except (engine.EngineError, OSError, subprocess.SubprocessError) as e:
                        return self.refuse(500, f"The installer could not describe this server: {e}")
                if path == "/api/run":
                    return self.run_state(int((query.get("since") or ["0"])[0] or 0))
                if path == "/api/logs":
                    return self.service_log((query.get("service") or [""])[0])
                return self.refuse(404, "Not found.")
            name = path.lstrip("/")
            if ASSET.match(name):
                return self.file(w.pages, name)
            return self.refuse(404, "Not found.")

        def do_POST(self):
            w.last_request = time.time()
            if not self.loopback_host():
                return self.refuse(421, "This server answers on its loopback address only.")
            if not self.authorised():
                return self.refuse(401, "Open the wizard with the link the installer printed.")
            if not self.same_origin_json():
                return self.refuse(403, "Refused: not a JSON request from this page.")
            path = urlsplit(self.path).path
            data = self.body()
            if data is None:
                return self.refuse(400, "The request was not a JSON object of a sensible size.")
            if path == "/api/validate":
                return self.validate(data)
            if path == "/api/install":
                return self.install(data)
            if path == "/api/secret":
                return self.secret()
            if path == "/api/report":
                return self.host_report()
            if path == "/api/harden-confirm":
                return self.harden_confirm()
            if path == "/api/close":
                self.json(200, {"closing": True})
                threading.Thread(target=self.server.shutdown, daemon=True).start()
                return None
            return self.refuse(404, "Not found.")

        def file(self, folder: str, name: str):
            path = os.path.join(folder, name)
            if not ASSET.match(name) or not os.path.isfile(path) or os.path.islink(path):
                return self.refuse(404, "Not found.")
            with open(path, "rb") as f:
                return self.send(200, f.read(), name.rsplit(".", 1)[1])

        def answers_of(self, data: dict):
            answers = data.get("answers")
            password = data.get("password")
            if not isinstance(answers, dict) or (password is not None and not isinstance(password, str)):
                return None, None
            return {str(k): v for k, v in answers.items()}, password

        def validate(self, data: dict):
            answers, password = self.answers_of(data)
            if answers is None:
                return self.refuse(400, "No answers.")
            catalogue = w.describe()
            return self.json(200, {"problems": engine.validate(catalogue, answers, password),
                                   "needs_password": engine.needs_password(catalogue, answers)})

        def install(self, data: dict):
            answers, password = self.answers_of(data)
            if answers is None:
                return self.refuse(400, "No answers.")
            with w.lock:
                if w.run is not None:
                    return self.refuse(409, "This wizard has already started an install.")
            catalogue = w.describe()
            problems = engine.validate(catalogue, answers, password)
            if problems:
                return self.json(422, {"problems": problems})
            if not engine.needs_password(catalogue, answers):
                password = None
            with w.lock:
                if w.run is not None:
                    return self.refuse(409, "This wizard has already started an install.")
                w.run = engine.Run(w.engine, answers, password)
                w.run.start()
            return self.json(202, {"state": w.run.state})

        def run_state(self, since: int):
            run = w.run
            if run is None:
                return self.json(200, {"state": "none"})
            events = run.events(max(0, since))
            return self.json(200, {
                "state": run.state, "returncode": run.returncode, "events": events,
                "next": max(0, since) + len(events), "transcript": run.transcript(),
                "secret_waiting": run.secret_waiting(), "elapsed": int(time.time() - run.started),
            })

        def service_log(self, service: str):
            # Only a service of the install found: the name reaches a command line.
            known = {s.get("name") for s in ((w.describe().get("install") or {}).get("services") or [])}
            if service not in known:
                return self.refuse(404, "Not a service of this install.")
            try:
                return self.json(200, {"service": service, "log": w.engine.logs(service)})
            except (OSError, subprocess.SubprocessError) as e:
                return self.refuse(500, f"The log could not be read: {e}")

        def secret(self):
            run = w.run
            secret = run.take_secret() if run else None
            if not secret:
                return self.refuse(410, "The authenticator key has been shown already, or there is none.")
            secret["qr"] = qr_svg(secret["uri"])
            return self.json(200, secret)

        def harden_confirm(self):
            # Only in Midgard's own Linux on a user's computer: on a server, keeping an SSH
            # or firewall change must come from a new SSH session (harden.py, the net).
            if not w.describe().get("hosted"):
                return self.refuse(409, "Confirm it from a new SSH session: sudo mg-install harden --confirm")
            try:
                kept, said = w.engine.harden_confirm()
            except (OSError, subprocess.SubprocessError) as e:
                return self.refuse(500, f"The change could not be kept: {e}")
            return self.json(200, {"kept": True}) if kept else self.refuse(409, said)

        def host_report(self):
            try:
                w.report = w.engine.report()
            except (OSError, subprocess.SubprocessError) as e:
                return self.refuse(500, f"The report could not be made: {e}")
            return self.json(200, w.report)

    return Handler


def tunnel_hint(port: int) -> str:
    user = os.environ.get("SUDO_USER") or "you"
    host = (os.environ.get("SSH_CONNECTION", "").split() + ["", "", ""])[2] or "this-server"
    return f"ssh -N -L {port}:127.0.0.1:{port} {user}@{host}"


def main(argv) -> int:
    ap = argparse.ArgumentParser(description="The Midgard installer's browser wizard.")
    ap.add_argument("--installer", required=True, help="mg-install")
    ap.add_argument("--design", required=True, help="ui/design-system/src")
    ap.add_argument("--release", help="the release folder get.sh verified")
    ap.add_argument("--pages", help="the wizard's pages (default: wizard/ beside this file)")
    ap.add_argument("--embedded", action="store_true",
                    help="started by a Midgard app: print one JSON line with the link, and nothing else")
    ap.add_argument("--port", type=int, default=0, help="the loopback port (default: a free one)")
    args = ap.parse_args(argv[1:])
    pages = args.pages or os.path.join(os.path.dirname(os.path.abspath(__file__)), "wizard")
    w = Wizard(engine.Engine(args.installer, args.release), pages, args.design)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), make_handler(w))
    server.daemon_threads = True
    port = server.server_address[1]

    def say(text: str = "") -> None:
        if not args.embedded:
            print(text)

    def watchdog():
        while True:
            time.sleep(15)
            if w.idle():
                say("\n  The wizard was idle for 30 minutes and has stopped. Run mg-install wizard again.")
                server.shutdown()
                return
    threading.Thread(target=watchdog, daemon=True).start()

    if args.embedded:
        # The app that started this shows the pages in a window of its own. The link is a
        # secret of this run: it goes to that app's pipe and nowhere else.
        print(json.dumps({"event": "wizard", "port": port, "url": f"http://127.0.0.1:{port}/#{w.token}"}))
    say()
    say("  The Midgard installer is waiting for you in your browser.")
    say()
    say("  1. On your own computer, open the tunnel (and leave it open):")
    say()
    say(f"       {tunnel_hint(port)}")
    say()
    say("  2. Then open this link there. It works for this run of the wizard only:")
    say()
    say(f"       http://127.0.0.1:{port}/#{w.token}")
    say()
    say("  Nothing here is reachable from the network. Ctrl+C stops the wizard, and an install")
    say("  it is running with it; run mg-install again to resume where it stopped.")
    say()
    sys.stdout.flush()
    try:
        server.serve_forever(poll_interval=0.5)
    except KeyboardInterrupt:
        say("\n  The wizard has stopped.")
    finally:
        server.server_close()
        if w.run is not None and w.run.state == "running":
            w.run.stop()
            say("  The install was stopped. Run mg-install again to resume where it stopped.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
