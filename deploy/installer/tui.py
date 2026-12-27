"""The installer's full-screen terminal UI: `sudo mg-install tui`.

The browser wizard's screens, in a terminal, for a plain SSH session or a console with
no browser. Like the wizard it asks and the engine installs: it reads
`mg-install describe`, gathers answers, checks them with engine.validate, starts
`mg-install --answers` and follows its events. The authenticator key is shown once on a
screen of its own and cleared.

Keys: Up and Down (or Tab) move, Space or Enter chooses, typing edits a field,
PgUp and PgDn scroll, F10 or Ctrl+N continues, Esc goes back, Ctrl+C quits.

Standard library only (curses), Python 3.8 or later. [RC-33]
"""

import argparse
import curses
import os
import shutil
import subprocess
import sys
import time
from typing import Callable, Dict, List, Optional

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import engine  # noqa: E402

SCREENS = ["welcome", "server", "use", "products", "model", "data", "people", "hardening", "review", "install"]
TITLES = {"welcome": "Welcome", "server": "The server", "use": "Use", "products": "Products",
          "model": "AI and access", "data": "Data and feeds", "people": "People", "hardening": "Hardening",
          "review": "Review", "install": "Install"}
MARK = {"ok": "✓", "warn": "!", "bad": "✗", "pass": "✓", "fail": "✗", "skip": "–"}


class Item:
    """One line, or one focusable control, on a screen."""

    def __init__(self, kind: str, text: str = "", key: str = "", value: str = "",
                 style: str = "body", action: Optional[Callable[[], None]] = None,
                 secret: bool = False, disabled: bool = False):
        self.kind, self.text, self.key, self.value = kind, text, key, value
        self.style, self.action, self.secret, self.disabled = style, action, secret, disabled

    @property
    def focusable(self) -> bool:
        return self.kind in ("toggle", "radio", "check", "field", "button") and not self.disabled


class App:
    def __init__(self, eng: engine.Engine, stdscr):
        self.eng, self.scr = eng, stdscr
        self.cat: dict = {}
        self.answers: Dict[str, str] = {}
        self.password = self.password2 = ""
        self.screen = "welcome"
        self.focus = 0
        self.scroll = 0
        self.problems: List[str] = []
        self.mode = "new"
        self.run: Optional[engine.Run] = None
        self.steps: List[dict] = []
        self.next_event = 0
        self.quit = False
        self.colours()

    # ---- drawing ----------------------------------------------------------------------
    def colours(self) -> None:
        curses.curs_set(0)
        self.attr = {"body": curses.A_NORMAL, "muted": curses.A_DIM, "head": curses.A_BOLD,
                     "accent": curses.A_BOLD, "ok": curses.A_BOLD, "warn": curses.A_BOLD,
                     "bad": curses.A_BOLD, "focus": curses.A_REVERSE}
        if not curses.has_colors():
            return
        curses.start_color()
        try:
            curses.use_default_colors()
            bg = -1
        except curses.error:
            bg = curses.COLOR_BLACK
        rich = curses.COLORS >= 256
        pairs = {"accent": 160 if rich else curses.COLOR_RED, "ok": 35 if rich else curses.COLOR_GREEN,
                 "warn": 214 if rich else curses.COLOR_YELLOW, "bad": 160 if rich else curses.COLOR_RED,
                 "muted": 246 if rich else curses.COLOR_WHITE, "forge": 166 if rich else curses.COLOR_YELLOW,
                 "mimir": 37 if rich else curses.COLOR_CYAN, "bifrost": 98 if rich else curses.COLOR_MAGENTA,
                 "heimdall": 178 if rich else curses.COLOR_YELLOW}
        for i, (name, fg) in enumerate(pairs.items(), 1):
            curses.init_pair(i, fg, bg)
            self.attr[name] = curses.color_pair(i) | (curses.A_BOLD if name != "muted" else 0)

    def put(self, y: int, x: int, text: str, style: str = "body") -> None:
        h, w = self.scr.getmaxyx()
        if 0 <= y < h and x < w:
            try:
                self.scr.addnstr(y, x, text, max(0, w - x - 1), self.attr.get(style, 0))
            except curses.error:
                pass

    def hosted(self) -> bool:
        """In Midgard's own Linux on a user's computer: no SSH tunnel to speak of."""
        return bool(self.cat.get("hosted"))

    def wrap(self, text: str, width: int) -> List[str]:
        out, line = [], ""
        for word in text.split():
            if line and len(line) + 1 + len(word) > width:
                out.append(line)
                line = word
            else:
                line = f"{line} {word}" if line else word
        return out + [line] if line else out or [""]

    def draw(self, items: List[Item]) -> None:
        self.scr.erase()
        h, w = self.scr.getmaxyx()
        idx = SCREENS.index(self.screen) + 1
        self.put(0, 0, " " * (w - 1), "focus")
        self.put(0, 1, f" MIDGARD INSTALLER  {idx}/{len(SCREENS)}  {TITLES[self.screen]} ", "focus")
        src = f"release {self.cat['release']['version']}" if self.cat.get("release") else "from this checkout"
        self.put(0, max(2, w - len(src) - 3), src, "focus")
        width = min(w - 6, 96)
        lines: List[tuple] = []          # (text, style, item index or None)
        focusables = [i for i, it in enumerate(items) if it.focusable]
        current = focusables[self.focus] if focusables else None
        for i, it in enumerate(items):
            style = "focus" if i == current else it.style
            if it.kind == "gap":
                lines.append(("", "body", None))
            elif it.kind in ("text", "title"):
                for ln in self.wrap(it.text, width):
                    lines.append((ln, "head" if it.kind == "title" else it.style, None))
            elif it.kind in ("toggle", "check"):
                on = self.answers.get(it.key) == "yes" if it.kind == "toggle" else it.value == "yes"
                first = True
                for ln in self.wrap(it.text, width - 4):
                    lines.append(((f"[{'x' if on else ' '}] " if first else "    ") + ln, style if first else it.style, i))
                    first = False
            elif it.kind == "radio":
                on = self.answers.get(it.key) == it.value
                lines.append((f"({'•' if on else ' '}) {it.text}", style, i))
            elif it.kind == "field":
                value = getattr(self, it.key) if it.secret else self.answers.get(it.key, "")
                shown = "•" * len(value) if it.secret else value
                lines.append((f"{it.text}: {shown}{'_' if i == current else ''}", style, i))
            elif it.kind == "button":
                lines.append((f"  {it.text}  ", style if not it.disabled else "muted", i))
        top = 2
        room = h - top - 2
        if current is not None:
            rows = [n for n, (_, _, ix) in enumerate(lines) if ix == current]
            if rows:
                if rows[0] < self.scroll:
                    self.scroll = rows[0]
                elif rows[-1] >= self.scroll + room:
                    self.scroll = rows[-1] - room + 1
        self.scroll = max(0, min(self.scroll, max(0, len(lines) - room)))
        for n, (text, style, _) in enumerate(lines[self.scroll:self.scroll + room]):
            self.put(top + n, 3, text, style)
        hint = "↑↓ move · Space choose · F10 continue · Esc back · Ctrl+C quit"
        if self.screen == "install":
            hint = "The install runs; its output follows. Ctrl+C stops it (mg-install resumes it)."
        self.put(h - 1, 1, hint, "muted")
        self.scr.refresh()

    # ---- answers --------------------------------------------------------------------------
    def A(self, k: str) -> str:
        return self.answers.get(k, "")

    def words(self, k: str) -> List[str]:
        return self.A(k).split()

    def profile(self) -> dict:
        return engine.profile(self.cat, self.A("PROFILE")) or {}

    def needs_password(self) -> bool:
        return engine.needs_password(self.cat, self.answers)

    def go(self, screen: str) -> None:
        self.screen, self.focus, self.scroll = screen, 0, 0

    def toggle_word(self, key: str, word: str, order: List[str]) -> None:
        have = set(self.words(key)) ^ {word}
        self.answers[key] = " ".join(x for x in order if x in have)

    # ---- screens ----------------------------------------------------------------------------
    def items(self) -> List[Item]:
        return getattr(self, "s_" + self.screen)()

    def nav(self, back: Optional[str], forward: Optional[str], label: str = "Continue",
            disabled: bool = False, action: Optional[Callable[[], None]] = None) -> List[Item]:
        out = [Item("gap")]
        if forward or action:
            out.append(Item("button", label, style="accent", disabled=disabled,
                            action=action or (lambda: self.go(forward))))
        if back:
            out.append(Item("button", "Back", action=lambda: self.go(back)))
        return out

    def s_welcome(self) -> List[Item]:
        c, inst = self.cat, self.cat.get("install") or {}
        src = (f"the signed release {c['release']['version']}, verified by mg-verify" if c.get("release")
               else "this source checkout, built on the server")
        out = [Item("title", "Install Midgard on this server"), Item("gap"),
               Item("text", f"{c['server']['os']} · {c['server']['arch']} · tier {c['server']['tier_name']}"),
               Item("text", f"Installs {src}.", "muted"), Item("gap")]
        if inst.get("status") == "orphaned":
            out += [Item("text", f"Midgard's Docker volumes are here, but {inst['dir']}/install.env is not. Installing "
                                 "over them keeps their data only with the same use as before.", "warn"), Item("gap")]
        elif inst.get("status"):
            up = inst.get("upgrade_to")
            out += [Item("text", f"Midgard is already installed in {inst['dir']} ({inst['profile']}, "
                                 f"{', '.join(inst.get('components') or []) or 'core only'}; {inst.get('source') or ''}; "
                                 f"{inst['status']}).", "warn"),
                    Item("gap"),
                    Item("button", f"Upgrade it to {up}: a checked backup first, put back if a check fails" if up
                         else "Check and repair it, with the same choices", style="accent", action=self.repair),
                    Item("button", "Change the choices (data is kept)", action=self.change),
                    Item("button", "Leave it as it is", action=self.leave)]
            services = inst.get("services") or []
            if services:
                bad = [x["name"] for x in services if x.get("state") != "running" or x.get("health") not in ("", None, "healthy")]
                out += [Item("gap"), Item("text", "SERVICES (each re-verifies its signed audit ledger when it starts)", "accent"),
                        Item("text", f"All {len(services)} running and healthy." if not bad else
                             f"Not running and healthy: {', '.join(bad)}. Read them with mg-install logs SERVICE.",
                             "ok" if not bad else "bad")]
            hist = inst.get("history")
            if hist:
                out += [Item("gap"), Item("text", "INSTALLER HISTORY", "accent"),
                        Item("text", "Every record follows the one before it." if hist.get("ok") else
                             "The history does NOT hold: " + " ".join(hist.get("problems") or []),
                             "ok" if hist.get("ok") else "bad")]
                for r in list(reversed(hist.get("records") or []))[:8]:
                    span = f" ({r['from']} → {r['to']})" if r.get("from") and r.get("to") and r["from"] != r["to"] else ""
                    out.append(Item("text", f"{r['seq']:>3}. {(r.get('time') or '')[:16].replace('T', ' ')}  {r['action']} "
                                            f"by {r['user']}: {r['result']}{span}", "muted"))
            return out
        out += [Item("text", "The next screens check the server, then ask what Midgard is for, the products, "
                             "the AI model, the data and the first people. Nothing changes until Install.")]
        return out + self.nav(None, "server", "Start")

    def from_install(self) -> None:
        inst = self.cat["install"]
        self.answers = engine.defaults(self.cat, inst["profile"])
        self.answers.update({
            "INSTALL_DIR": inst["dir"], "COMPONENTS": " ".join(inst.get("components") or []),
            "MODEL": inst.get("model") or "granite", "CONSOLE": inst.get("console") or "yes",
            "FEEDS": " ".join(inst.get("feeds") or []), "OPERATOR": inst.get("operator") or "",
            "OPERATOR_TOTP": inst.get("operator_totp") or "yes", "ADMIN_1": inst.get("admin_1") or "",
            "ADMIN_2": inst.get("admin_2") or "", "SECURITY_OFFICER": inst.get("security_officer") or "",
            "SAMPLES_ZIP": inst.get("samples_zip") or "", "HARDEN": "",
            "TWO_PERSON_APPROVALS": inst.get("two_person") or "no"})
        pub = self.cat.get("publish") or {}
        if pub.get("published"):
            # Published already: kept as it is (publishing the same domain again changes nothing).
            self.answers.update({"PUBLISH_ON": "yes", "PUBLISH_DOMAIN": pub["domain"], "PUBLISH_CERTIFICATE": pub["certificate"],
                                 "PUBLISH_CERT_FILE": pub["cert"], "PUBLISH_KEY_FILE": pub["key"], "PUBLISH_ACME_TOS": "yes",
                                 "PUBLISH_MICROSOFT": inst.get("microsoft") or "no"})

    def repair(self) -> None:
        self.mode = "repair"
        self.from_install()
        self.go("review")

    def change(self) -> None:
        self.mode = "change"
        self.from_install()
        self.go("server")

    def leave(self) -> None:
        self.quit = True

    def s_server(self) -> List[Item]:
        c, s = self.cat, self.cat["server"]
        out = [Item("title", "The server"),
               Item("text", "What this server is, and whether it can run Midgard. These checks only read.", "muted"),
               Item("gap"),
               Item("text", f"Processor   {s['cpus']} cores {s.get('cpu_model') or ''}"),
               Item("text", f"Memory      {s['ram_gb']} GB      Free disk  {s['disk_free_gb']} GB"),
               Item("text", f"Docker      {s.get('docker') or 'not installed'}      Python  {s.get('python') or 'not installed'}"),
               Item("gap"), Item("text", "SERVER CHECK", "accent")]
        for k in c.get("checks", []):
            out.append(Item("text", f"{MARK.get(k['level'], '·')} {k['text']}", k["level"]))
        if not s.get("docker"):
            out += [Item("gap"), Item("toggle", "Install Docker Engine and Compose from Docker's own repository",
                                      "INSTALL_DOCKER")]
        host = c.get("host") or {}
        if host:
            out += [Item("gap"), Item("text", "HOST CHECKS (problems and signs of compromise; an indicator is not proof)", "accent")]
            for k in host.get("checks", []):
                detail = f" — {k['detail']}" if k.get("detail") else ""
                style = {"pass": "ok", "fail": "bad", "warn": "warn"}.get(k["status"], "muted")
                out.append(Item("text", f"{MARK.get(k['status'], '·')} {k['title']}{detail}", style))
        fails = engine.host_failures(c)
        if fails:
            out += [Item("gap"), Item("toggle", "I have looked into each failed check. Continue the install.",
                                      "HOST_CHECKS_REVIEWED")]
        out.append(Item("button", "Run every check and write the report", action=self.report))
        blocked = c.get("blocking") or (not s.get("docker") and self.A("INSTALL_DOCKER") != "yes") or \
            (fails and self.A("HOST_CHECKS_REVIEWED") != "yes")
        if c.get("blocking"):
            out += [Item("gap"), Item("text", "This server cannot run Midgard until the items marked ✗ are fixed.", "bad")]
        return out + self.nav("welcome", "use", disabled=bool(blocked))

    def report(self) -> None:
        self.message("Running every host check, the slow ones too. This can take a few minutes…")
        r = self.eng.report()
        lines = [f"The report: {r['path']}" if r.get("path") else "The report could not be written."]
        for k in ((r.get("report") or {}).get("checks") or []):
            if k.get("status") != "pass":
                lines.append(f"{MARK.get(k['status'], '·')} {k['title']}: {k.get('detail') or k['status']}")
        self.message("\n".join(lines) + "\n\nPress any key.", wait=True)

    def s_use(self) -> List[Item]:
        out = [Item("title", "What will you use Midgard for?"),
               Item("text", "Each use brings a starter schema, its policy, recommended products and security "
                            "settings.", "muted"), Item("gap")]
        for p in self.cat["profiles"]:
            out.append(Item("radio", f"{p['title']}", "PROFILE", p["id"], action=lambda p=p: self.choose_profile(p["id"])))
        p = self.profile()
        if p:
            out += [Item("gap"), Item("text", p["summary"])]
            for n in p.get("notes", []):
                out.append(Item("text", "· " + n, "muted"))
            inst = self.cat.get("install") or {}
            if inst.get("profile") and inst["profile"] != p["id"]:
                out += [Item("gap"), Item("text", f"This enclosure was made for {inst['profile']}: changing the use "
                                                  "deletes its users, keys and data.", "bad"),
                        Item("toggle", "Start a fresh enclosure for this use, deleting the old one.", "FRESH_CONFIRM")]
        inst = self.cat.get("install") or {}
        fresh = p and inst.get("profile") and inst["profile"] != p["id"] and self.A("FRESH_CONFIRM") != "yes"
        return out + self.nav("server", "products", disabled=not p or bool(fresh))

    def choose_profile(self, pid: str) -> None:
        keep = self.answers
        self.answers = engine.defaults(self.cat, pid)
        for k in ("INSTALL_DIR", "OPERATOR", "ADMIN_1", "ADMIN_2", "SECURITY_OFFICER", "HOST_CHECKS_REVIEWED", "INSTALL_DOCKER", "FRESH_CONFIRM"):
            if keep.get(k):
                self.answers[k] = keep[k]

    def s_products(self) -> List[Item]:
        order = [c["id"] for c in self.cat["components"]]
        rec = self.profile().get("components", [])
        out = [Item("title", "Products"),
               Item("text", "Midgard, the core, is always installed: identity, the object fabric, policy and "
                            "the signed audit ledger. Add the products you need.", "muted"), Item("gap")]
        for c in self.cat["components"]:
            on = "yes" if c["id"] in self.words("COMPONENTS") else "no"
            label = f"{c['title']}{' (recommended)' if c['id'] in rec else ''} — {c['description']}"
            out.append(Item("check", label, value=on, style=c["id"],
                            action=lambda c=c: self.toggle_product(c["id"], order)))
        return out + self.nav("use", "model")

    def toggle_product(self, cid: str, order: List[str]) -> None:
        self.toggle_word("COMPONENTS", cid, order)
        if cid == "heimdall" and cid not in self.words("COMPONENTS"):
            self.answers["FEEDS"] = ""

    def s_model(self) -> List[Item]:
        out = [Item("title", "AI and access"), Item("gap")]
        if "mimir" in self.words("COMPONENTS"):
            out += [Item("text", "MIMIR'S MODEL", "accent"),
                    Item("radio", "Granite 3.3 2B: a real model on the CPU, fetched and verified", "MODEL", "granite"),
                    Item("radio", "Reference: fixed answers, for testing the wiring only", "MODEL", "reference")]
            if self.A("MODEL") == "granite":
                out.append(Item("field", "A Granite GGUF already on this server (optional)", "MODEL_FILE"))
            out.append(Item("gap"))
        out += [Item("text", "THE WEB CONSOLE", "accent"),
                Item("toggle", "Serve the web console on 127.0.0.1:5173, reached "
                     + ("from this computer" if self.hosted() else "through an SSH tunnel"), "CONSOLE")]
        out += [Item("gap"), Item("text", "ACCESS", "accent"),
                Item("text", ("From this computer" if self.hosted() else "Through an SSH tunnel, as now") + ": nothing is opened. Optionally also on a domain over "
                             "HTTPS: nginx serves the console and gateway on one https:// address; the firewall "
                             "opens 443, and 80 only while a certificate is issued. mg-install unpublish undoes it.", "muted"),
                Item("toggle", "Also publish Midgard on a domain over HTTPS", "PUBLISH_ON")]
        pub = self.cat.get("publish") or {}
        if pub.get("published"):
            out.append(Item("text", f"Published now on {pub['url']}.", "ok"))
        if self.A("PUBLISH_ON") == "yes":
            self.answers.setdefault("PUBLISH_CERTIFICATE", "letsencrypt")
            out += [Item("field", "Domain name (its DNS points at this server)", "PUBLISH_DOMAIN"),
                    Item("radio", "Let's Encrypt: issued and renewed by itself; port 80 must reach this server",
                         "PUBLISH_CERTIFICATE", "letsencrypt"),
                    Item("radio", "Your own certificate: PEM files on this server, renewed by you",
                         "PUBLISH_CERTIFICATE", "own")]
            if self.A("PUBLISH_CERTIFICATE") == "own":
                out += [Item("field", "Certificate file, with its chain (absolute path)", "PUBLISH_CERT_FILE"),
                        Item("field", "Private key file, no passphrase (absolute path)", "PUBLISH_KEY_FILE")]
            else:
                out += [Item("field", "Email for expiry notices (optional)", "PUBLISH_EMAIL"),
                        Item("toggle", "I accept the Let's Encrypt Subscriber Agreement (letsencrypt.org/repository)",
                             "PUBLISH_ACME_TOS")]
            out += [Item("toggle", "Open the way to sign in with Microsoft 365", "PUBLISH_MICROSOFT"),
                    Item("text", "The only thing in Midgard that leaves this server: login.microsoftonline.com and "
                                 "nothing else. Nobody gets in until two administrators add an organisation.", "muted")]
        return out + self.nav("products", "data")

    def s_data(self) -> List[Item]:
        out = [Item("title", "Data and feeds"),
               Item("text", "The repository's openly licensed sample data is loaded. For the full set, give "
                            "the path of midgard-sample-datasets.zip on this server.", "muted"),
               Item("field", "Full sample datasets zip (optional)", "SAMPLES_ZIP")]
        if "heimdall" in self.words("COMPONENTS"):
            order = [f["id"] for f in self.cat.get("feed_families", [])]
            out += [Item("gap"), Item("text", "HEIMDALL FEEDS (recorded; replayed, signed by each feed's identity)", "accent")]
            for f in self.cat.get("feed_families", []):
                on = "yes" if f["id"] in self.words("FEEDS") else "no"
                out.append(Item("check", f"{f['id']}: {f['present']} of {f['total']} feeds in the open set", value=on,
                                action=lambda f=f: self.toggle_word("FEEDS", f["id"], order)))
        return out + self.nav("model", "people")

    def s_people(self) -> List[Item]:
        p = self.profile()
        locked = p.get("totp") == "required"
        if locked:
            self.answers["OPERATOR_TOTP"] = "yes"
        out = [Item("title", "People"), Item("gap"), Item("text", "THE FIRST USER", "accent"),
               Item("field", "User name (for example j.smith)", "OPERATOR")]
        if self.needs_password():
            out += [Item("field", "Password (12 characters or more)", "password", secret=True),
                    Item("field", "The password again", "password2", secret=True)]
        out.append(Item("toggle", "Require an authenticator code at sign-in" + (" (required for this use)" if locked else ""),
                        "OPERATOR_TOTP", disabled=locked))
        if int(p.get("admins") or 0) >= 2:
            out += [Item("gap"), Item("text", "ADMINISTRATORS, FOR DUAL CONTROL", "accent"),
                    Item("field", "First administrator", "ADMIN_1"), Item("field", "Second administrator", "ADMIN_2"),
                    Item("field", "Security officer (optional)", "SECURITY_OFFICER"),
                    Item("text", "The officer can stand in when an administrator is out of reach, in a "
                         "time-limited break-glass window. One can't be added after the install.")]
        # Who approves a human-gated action; every decision needs an authenticator code.
        out += [Item("gap"), Item("text", "APPROVING ACTIONS", "accent"),
                Item("text", "Every approval needs a fresh code from the approver's authenticator. The first user "
                             "can run and approve actions." + (f" Two people is recommended for {p.get('title')}."
                                                               if p.get("two_person") == "yes" else ""), "muted"),
                Item("radio", "One person: whoever asked may approve their own, with their code",
                     "TWO_PERSON_APPROVALS", "no"),
                Item("radio", "Two people: someone else approves (add approvers with mg-install add-user)",
                     "TWO_PERSON_APPROVALS", "yes")]
        return out + self.nav("data", "hardening")

    def s_hardening(self) -> List[Item]:
        mods = self.cat.get("hardening")
        out = [Item("title", "Hardening"),
               Item("text", "Each module's changes are recorded: sudo mg-install harden --undo puts them back. "
                            "Applied last, once Midgard runs.", "muted"), Item("gap")]
        if not mods:
            return out + [Item("text", "The plans need root and Python. Harden later with sudo mg-install harden.", "warn")] \
                + self.nav("people", "review")
        order = [m["id"] for m in mods]
        for m in mods:
            can = m["status"] == "ready"
            on = "yes" if can and m["id"] in self.words("HARDEN") else "no"
            label = {"ready": "", "done": " (already done)", "blocked": " (cannot apply)", "unsupported": " (not here)"}[m["status"]]
            out.append(Item("check", f"{m['title']}{label} — {m['summary']}", value=on, disabled=not can,
                            style="body" if can else "muted",
                            action=lambda m=m: self.toggle_word("HARDEN", m["id"], order)))
            if m.get("why"):
                out.append(Item("text", "    " + m["why"], "bad" if m["status"] == "blocked" else "muted"))
            for c in m.get("changes", [])[:6]:
                first = (str(c.get("after") or "").splitlines() or [""])[0]
                out.append(Item("text", f"      {c['what']}: {first[:70]}", "muted"))
            if m.get("risky") and can:
                out.append(Item("text", "    Reverts in 5 minutes unless "
                                + ("you keep it." if self.hosted() else "confirmed from a NEW SSH session."), "warn"))
        if "auto-updates" in self.words("HARDEN"):
            out += [Item("gap"), Item("field", "Reboot window for updates, HH:MM (optional)", "HARDEN_REBOOT_TIME")]
        return out + self.nav("people", "review")

    def s_review(self) -> List[Item]:
        p = self.profile()
        names = {c["id"]: c["title"] for c in self.cat["components"]}
        rows = [("Use", p.get("title", "—")),
                ("Products", ", ".join(["Midgard"] + [names[c] for c in self.words("COMPONENTS")])),
                ("Web console", "yes, on 127.0.0.1:5173" if self.A("CONSOLE") == "yes" else "no"),
                ("First user", self.A("OPERATOR") + (", with an authenticator code" if self.A("OPERATOR_TOTP") == "yes" else "")),
                ("Source", f"signed release {self.cat['release']['version']}" if self.cat.get("release") else "this checkout")]
        if "mimir" in self.words("COMPONENTS"):
            rows.insert(2, ("AI model", self.A("MODEL")))
        if "heimdall" in self.words("COMPONENTS"):
            rows.append(("Feeds", ", ".join(self.words("FEEDS")) or "none"))
        if int(p.get("admins") or 0) >= 2:
            rows.append(("Administrators", f"{self.A('ADMIN_1')} and {self.A('ADMIN_2')}"))
            rows.append(("Security officer", self.A("SECURITY_OFFICER") or "none"))
        titles = {m["id"]: m["title"] for m in (self.cat.get("hardening") or [])}
        way = "This computer" if self.hosted() else "SSH tunnel"
        rows.append(("Access", f"{way}, and https://{self.A('PUBLISH_DOMAIN')}/" if self.A("PUBLISH_ON") == "yes"
                     and self.A("PUBLISH_DOMAIN") else f"{way} only"))
        rows.append(("Approvals", "two people" if self.A("TWO_PERSON_APPROVALS") == "yes"
                     else "one person, with an authenticator code"))
        rows.append(("Hardening", ", ".join(titles.get(m, m) for m in self.words("HARDEN")) or "none"))
        out = [Item("title", "Review"), Item("gap")]
        out += [Item("text", f"{k:<16}{v}") for k, v in rows]
        out += [Item("gap"), Item("field", "Install folder", "INSTALL_DIR")]
        if self.problems:
            out += [Item("gap"), Item("text", "Fix these first:", "bad")] + [Item("text", "· " + x, "bad") for x in self.problems]
        out += [Item("gap"), Item("text", "Install starts the work: packages, the firewall rule and folders change "
                                          "from here on. It takes 10 to 60 minutes.", "muted")]
        return out + self.nav("welcome" if self.mode == "repair" else "hardening", None, "Install", action=self.start_install)

    def start_install(self) -> None:
        answers = {k: v for k, v in self.answers.items() if k in self.cat["answer_keys"]}
        # Only the answers of the certificate chosen, and none unless publishing.
        own = self.A("PUBLISH_CERTIFICATE") == "own"
        keep = {"PUBLISH_DOMAIN", "PUBLISH_CERTIFICATE", "PUBLISH_MICROSOFT"} | ({"PUBLISH_CERT_FILE", "PUBLISH_KEY_FILE"} if own
                                                            else {"PUBLISH_EMAIL", "PUBLISH_ACME_TOS"})
        answers = {k: v for k, v in answers.items()
                   if not k.startswith("PUBLISH_") or (self.A("PUBLISH_ON") == "yes" and k in keep)}
        if self.A("FRESH_CONFIRM") == "yes":
            answers["FRESH"] = "DELETE"
        password = self.password if self.needs_password() else None
        if password is not None and self.password != self.password2:
            self.problems = ["The two passwords differ."]
            return
        self.problems = engine.validate(self.cat, answers, password)
        if self.problems:
            return
        self.run = engine.Run(self.eng, answers, password)
        self.password = self.password2 = ""
        self.run.start()
        self.go("install")

    def s_install(self) -> List[Item]:
        r = self.run
        assert r is not None
        for e in r.events(self.next_event):
            self.next_event += 1
            if e.get("event") == "harden-pending":
                self.pending = e
            if e.get("event") == "published":
                self.published = e.get("url")
            if e.get("event") == "step-start":
                self.steps.append({"id": e["id"], "title": e["title"], "state": "running"})
            elif e.get("event") in ("step-done", "step-failed"):
                for s in reversed(self.steps):
                    if s["id"] == e["id"] and s["state"] == "running":
                        s["state"] = "done" if e["event"] == "step-done" else "failed"
                        s["seconds"] = e.get("seconds")
                        break
        if r.state == "failed":
            for s in self.steps:
                if s["state"] == "running":
                    s["state"] = "failed"
        head = {"running": f"Installing… {int(time.time() - r.started)} s", "done": "Installed. Every check passed.",
                "failed": "The install stopped. Fix the cause, then run mg-install again: it resumes."}[r.state]
        out = [Item("title", head), Item("gap")]
        if getattr(self, "published", None):
            out += [Item("text", f"Published: Midgard is on {self.published}. "
                                 + ("This computer still reaches it directly." if self.hosted() else "The SSH tunnel keeps working too."), "ok"),
                    Item("gap")]
        if getattr(self, "pending", None):
            out += [Item("text", f"The {self.pending.get('modules')} change reverts by itself at {self.pending.get('until')} "
                                 + ("unless you keep it. In another terminal here:" if self.hosted() else
                                    "unless you confirm it. Open a NEW SSH session now and run there:"), "warn"),
                    Item("text", "    sudo mg-install harden --confirm", "accent"), Item("gap")]
        spin = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"[int(time.time() * 8) % 10]
        for s in self.steps:
            mark = {"running": spin, "done": "✓", "failed": "✗"}[s["state"]]
            secs = f"  ({s['seconds']}s)" if s.get("seconds") is not None else ""
            out.append(Item("text", f"{mark} {s['title']}{secs}", {"running": "accent", "done": "ok", "failed": "bad"}[s["state"]]))
        if r.state != "running":
            out += [Item("gap"), Item("text", "THE INSTALLER'S OUTPUT", "accent")]
            out += [Item("text", ln or " ", "muted") for ln in r.transcript(40)]
            out += [Item("gap"), Item("button", "Close", action=self.leave)]
        return out

    # ---- the authenticator key, once ----------------------------------------------------------
    def show_secret(self) -> None:
        assert self.run is not None
        s = self.run.take_secret()
        if not s:
            return
        qr = ""
        if shutil.which("qrencode"):
            qr = subprocess.run(["qrencode", "-t", "UTF8", "-m", "1", s["uri"]], stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, check=False).stdout.decode(errors="replace")
        text = ("SET UP THE AUTHENTICATOR APP NOW\n\n"
                f"For {s['account']}. Scan the code with an authenticator app, or type the key in. It is shown "
                "once and is not saved anywhere.\n\n" + (qr + "\n" if qr else "") + f"Key:  {s['key']}\n\n"
                "Press Enter once the app shows a 6-digit code for Midgard.")
        self.message(text, wait=True, keys=(10, 13, curses.KEY_ENTER))
        s.clear()
        del text, qr
        self.scr.clear()

    def message(self, text: str, wait: bool = False, keys=None) -> None:
        self.scr.erase()
        h, w = self.scr.getmaxyx()
        y = 1
        for para in text.split("\n"):
            # QR rows keep their shape; prose is wrapped.
            rows = [para] if any(ch in para for ch in "█▀▄") else self.wrap(para, min(w - 6, 96))
            for ln in rows:
                self.put(y, 3, ln, "warn" if y == 1 else "body")
                y += 1
        self.scr.refresh()
        if wait:
            self.scr.nodelay(False)
            while True:
                k = self.scr.getch()
                if keys is None or k in keys:
                    break

    # ---- keys -------------------------------------------------------------------------------
    def loop(self) -> None:
        self.message("Looking at this server: its facts, the server check and the quick host checks…")
        self.cat = self.eng.describe()
        first = (self.cat.get("install") or {}).get("profile") or ""
        self.answers = engine.defaults(self.cat, first) if first else engine.defaults(self.cat, "")
        self.answers["PROFILE"] = first if (self.cat.get("install") or {}).get("status") else ""
        self.scr.keypad(True)
        while not self.quit:
            items = self.items()
            focusables = [i for i, it in enumerate(items) if it.focusable]
            self.focus = min(self.focus, max(0, len(focusables) - 1))
            self.draw(items)
            if self.screen == "install":
                assert self.run is not None
                if self.run.secret_waiting():
                    self.show_secret()
                    continue
                self.scr.timeout(250 if self.run.state == "running" else -1)
            else:
                self.scr.timeout(-1)
            k = self.scr.getch()
            if k == -1:
                continue
            self.key(k, items, focusables)

    def key(self, k: int, items: List[Item], focusables: List[int]) -> None:
        current = items[focusables[self.focus]] if focusables else None
        if k in (curses.KEY_DOWN, 9):
            self.focus = (self.focus + 1) % max(1, len(focusables))
        elif k in (curses.KEY_UP, curses.KEY_BTAB):
            self.focus = (self.focus - 1) % max(1, len(focusables))
        elif k == curses.KEY_NPAGE:
            self.scroll += 10
        elif k == curses.KEY_PPAGE:
            self.scroll = max(0, self.scroll - 10)
        elif k == 27 and self.screen not in ("welcome", "install"):
            self.go(SCREENS[max(0, SCREENS.index(self.screen) - 1)])
        elif k in (curses.KEY_F10, 14):
            # The screen's primary button: Continue, Start or Install.
            buttons = [it for it in items if it.kind == "button" and it.style == "accent" and not it.disabled]
            if buttons and buttons[0].action:
                buttons[0].action()
        elif current is not None and current.kind == "field" and k not in (10, 13, curses.KEY_ENTER, 32):
            self.edit(current, k)
        elif current is not None and current.kind == "field" and k == 32:
            self.edit(current, k)
        elif current is not None and k in (10, 13, curses.KEY_ENTER, 32):
            if current.kind == "toggle":
                self.answers[current.key] = "no" if self.A(current.key) == "yes" else "yes"
            elif current.kind == "radio":
                if current.action:
                    current.action()
                else:
                    self.answers[current.key] = current.value
            elif current.action:
                current.action()

    def edit(self, item: Item, k: int) -> None:
        value = getattr(self, item.key) if item.secret else self.A(item.key)
        if k in (curses.KEY_BACKSPACE, 127, 8):
            value = value[:-1]
        elif 32 <= k < 127 and not (k == 32 and not item.secret):
            value += chr(k)
        else:
            return
        if item.secret:
            setattr(self, item.key, value)
        else:
            self.answers[item.key] = value


def main(argv) -> int:
    ap = argparse.ArgumentParser(description="The Midgard installer, full screen.")
    ap.add_argument("--installer", required=True)
    ap.add_argument("--design", help="unused here; the browser wizard's")
    ap.add_argument("--release")
    args = ap.parse_args(argv[1:])
    if not sys.stdin.isatty():
        print("mg-install tui needs a terminal. Use mg-install --answers FILE for an unattended install.")
        return 2
    os.environ.setdefault("ESCDELAY", "25")
    eng = engine.Engine(args.installer, args.release)
    outcome: Dict[str, Optional[engine.Run]] = {"run": None}

    def body(stdscr):
        app = App(eng, stdscr)
        try:
            app.loop()
        finally:
            outcome["run"] = app.run

    try:
        curses.wrapper(body)
    except KeyboardInterrupt:
        run = outcome["run"]
        if run is not None and run.state == "running":
            run.stop()
            print("The install was stopped. Run mg-install again to resume where it stopped.")
        return 130
    except engine.EngineError as e:
        print(f"The installer could not describe this server: {e}")
        return 1
    run = outcome["run"]
    if run is not None:
        print("\n".join(run.transcript(60)))
        return 0 if run.state == "done" else 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
