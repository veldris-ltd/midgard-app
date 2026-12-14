"""Publishing Midgard on a domain over HTTPS: `sudo mg-install publish`.

Optional: by default Midgard is reached through an SSH tunnel and nothing is opened
(docs/plans/2026-12-09-server-installer-design.md, section 5). Published, nginx on the
host serves the console and the gateway on one origin, https://DOMAIN, with a
certificate from Let's Encrypt or the owner's own:

  https://DOMAIN/          the console      (127.0.0.1:5173)
  https://DOMAIN/api/v1/   the gateway edge (127.0.0.1:7710)

TLS 1.2 and 1.3 only, HSTS, and the console's own security headers passed through. The
gateway is told the proxy's address (`--trusted-proxy`) so each client is charged its
own login attempts. Port 80 answers only Let's Encrypt's challenge and a redirect, and
Midgard's firewall (harden.py) opens it only while a certificate is issued or renewed;
443 is opened for as long as Midgard is published. Loopback and the tunnel keep working.

Every change goes into a journal (harden.py's, in its own folder), so `unpublish` puts
the server back as it was: the site, the certificate, the packages added, the
firewall.

    publish.py plan --domain D [--certificate letsencrypt|own] [...] [--json]
    publish.py apply --domain D [--certificate letsencrypt|own] [...]
    publish.py undo                       unpublish: put back what apply changed
    publish.py status [--json]            published or not, and the certificate's dates
    publish.py hook pre|post|deploy       what certbot runs around each issue and renewal

Standard library only, Python 3.8 or later. [RC-33] [NFR-SEC-1]
"""

import argparse
import datetime as dt
import ipaddress
import json
import os
import re
import shlex
import socket
import sys
from typing import Callable, Dict, List, Optional

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from harden import (  # noqa: E402  (one Host, one journal, one firewall)
    FIREWALL_FILE,
    PUBLISH_STATE,
    Firewall,
    HardenError,
    Host,
    Journal,
    Module,
    undo_actions,
)

STATE_DIR = "/var/lib/midgard/publish"
SITE_FILE = "/etc/nginx/conf.d/midgard.conf"
TLS_DIR = "/etc/midgard/tls"
ACME_ROOT = "/var/lib/midgard/acme"
DEBIAN_DEFAULT_SITE = "/etc/nginx/sites-enabled/default"
CONSOLE_UPSTREAM = "127.0.0.1:5173"
GATEWAY_UPSTREAM = "127.0.0.1:7710"
MODULE = "publish"

# A DNS name of two labels or more, each 1 to 63 letters, digits or hyphens, not
# starting or ending with a hyphen; lowercase, 253 characters at most. Nothing else
# reaches nginx's configuration or certbot's command line.
LABEL = r"(?!-)[a-z0-9-]{1,63}(?<!-)"
DOMAIN = re.compile(rf"^{LABEL}(\.{LABEL})+$")


class PublishError(HardenError):
    pass


def check_domain(domain: str) -> str:
    d = domain.strip().lower().rstrip(".")
    if len(d) > 253 or not DOMAIN.match(d):
        raise PublishError(f"{domain!r} is not a domain name (for example midgard.example.com).")
    try:
        ipaddress.ip_address(d)
    except ValueError:
        pass
    else:
        raise PublishError(f"{domain} is an address: publishing needs a domain name, for its certificate.")
    if d.rsplit(".", 1)[-1].isdigit():
        raise PublishError(f"{domain} ends in a number, so it is not a domain name.")
    return d


def nginx_site(domain: str, cert: str, key: str, ipv6: bool) -> str:
    """The site: port 80 for the ACME challenge and a redirect, 443 for Midgard."""
    v6 = lambda port, extra="": f"    listen [::]:{port}{extra};\n" if ipv6 else ""  # noqa: E731
    return f"""# Written by mg-install publish (publish.py). `sudo mg-install unpublish` removes it;
# edits are lost on the next publish. [RC-33] [NFR-SEC-1]
server {{
    listen 80;
{v6(80)}    server_name {domain};
    server_tokens off;

    location ^~ /.well-known/acme-challenge/ {{
        root {ACME_ROOT};
        default_type text/plain;
    }}
    location / {{
        return 301 https://{domain}$request_uri;
    }}
}}

server {{
    listen 443 ssl;
{v6(443, " ssl")}    server_name {domain};
    server_tokens off;

    ssl_certificate {cert};
    ssl_certificate_key {key};
    ssl_protocols TLSv1.2 TLSv1.3;
    ssl_ciphers ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305;
    ssl_prefer_server_ciphers off;
    ssl_session_cache shared:midgard_tls:10m;
    ssl_session_timeout 1d;
    ssl_session_tickets off;

    add_header Strict-Transport-Security "max-age=63072000" always;

    # The gateway refuses a body over 1 MiB itself; nothing larger is passed on.
    client_max_body_size 1m;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header Connection "";
    # The client's own address, replacing anything it sent: the gateway believes this
    # header from this proxy only (--trusted-proxy). [VLD-ANB-MIDGARD-0005]
    proxy_set_header X-Forwarded-For $remote_addr;
    proxy_set_header X-Forwarded-Proto https;

    location /api/v1/ {{
        proxy_pass http://{GATEWAY_UPSTREAM};
        proxy_buffering off;
        proxy_read_timeout 300s;
    }}
    location / {{
        proxy_pass http://{CONSOLE_UPSTREAM};
    }}
}}
"""


def certbot_hook(which: str) -> str:
    """The command certbot runs as a hook, kept in its renewal settings."""
    return " ".join(shlex.quote(a) for a in [sys.executable, "-I", os.path.abspath(__file__), "hook", which])


class Publish(Module):
    id, title = MODULE, "Publish over HTTPS"
    summary = ("nginx serves the console and the gateway on https://DOMAIN with a Let's Encrypt or your own "
               "certificate; the firewall opens 443, and port 80 only while a certificate is issued.")

    resolve = staticmethod(socket.getaddrinfo)   # a stand-in in the tests

    def __init__(self, host: Host, options: Optional[Dict[str, str]] = None):
        super().__init__(host, options)
        self.domain = check_domain(self.o.get("domain", ""))
        self.mode = self.o.get("certificate") or "letsencrypt"
        if self.mode not in ("letsencrypt", "own"):
            raise PublishError(f"The certificate is from letsencrypt or your own (own), not {self.mode!r}.")

    # ---- where things go ---------------------------------------------------------------
    def cert_paths(self):
        if self.mode == "own":
            return f"{TLS_DIR}/{self.domain}.crt", f"{TLS_DIR}/{self.domain}.key"
        live = f"/etc/letsencrypt/live/{self.domain}"
        return f"{live}/fullchain.pem", f"{live}/privkey.pem"

    def ipv6(self) -> bool:
        return self.h.read("/proc/net/if_inet6") not in (None, b"")

    def site(self) -> str:
        cert, key = self.cert_paths()
        return nginx_site(self.domain, cert, key, self.ipv6())

    def state(self) -> str:
        cert, key = self.cert_paths()
        return json.dumps({"domain": self.domain, "certificate": self.mode, "cert": cert, "key": key,
                           "url": f"https://{self.domain}/"}, indent=2) + "\n"

    def packages(self) -> List[str]:
        want = ["nginx"]
        if self.mode == "letsencrypt":
            if self.h.family() == "redhat" and "certbot" not in self.h.packages():
                want.append("epel-release")   # certbot comes from EPEL on RHEL and its rebuilds
            want.append("certbot")
        return want

    def other_firewall(self) -> Optional[str]:
        if "Status: active" in self.h.run("ufw", "status")[1]:
            return "ufw"
        if self.h.run("firewall-cmd", "--state")[1].strip() == "running":
            return "firewalld"
        return None

    def our_firewall(self) -> bool:
        return self.h.read(FIREWALL_FILE) is not None

    def firewall_ports(self) -> List[str]:
        m = re.search(r"tcp dport \{ ([0-9, ]+) \} accept", self.h.text(FIREWALL_FILE) or "")
        return [p.strip() for p in m.group(1).split(",")] if m else []

    def firewall_rules(self) -> str:
        """Midgard's firewall as the firewall module writes it once publish.json exists,
        keeping every port it allows now (SSH, and any the owner added)."""
        return Firewall(self.h, {"open_ports": " ".join(self.firewall_ports())}).rules()

    # ---- checks ------------------------------------------------------------------------
    def check_own_certificate(self) -> List[str]:
        """The owner's certificate and key: readable, the key unencrypted and matching,
        the name covered, and in date. Returns what is wrong, empty when nothing is."""
        cert, key = self.o.get("cert_file", ""), self.o.get("key_file", "")
        if not cert or not key:
            return ["Give the certificate (with its chain) and its private key: --cert-file and --key-file."]
        problems = []
        for what, path in (("certificate", cert), ("key", key)):
            if self.h.read(path) is None:
                problems.append(f"The {what} {path} cannot be read.")
        if problems:
            return problems
        if not self.h.has("openssl"):
            return ["openssl is needed to check the certificate, and it is not installed."]
        rc, out = self.h.run("openssl", "x509", "-in", str(self.h.path(cert)), "-noout", "-checkhost", self.domain)
        if rc != 0 or "does match" not in out:
            problems.append(f"The certificate does not name {self.domain}.")
        if self.h.run("openssl", "x509", "-in", str(self.h.path(cert)), "-noout", "-checkend", "0")[0] != 0:
            problems.append("The certificate has expired.")
        elif self.h.run("openssl", "x509", "-in", str(self.h.path(cert)), "-noout", "-checkend", str(14 * 86400))[0] != 0:
            problems.append("The certificate expires within 14 days.")
        rc1, pub_cert = self.h.run("openssl", "x509", "-in", str(self.h.path(cert)), "-noout", "-pubkey")
        rc2, pub_key = self.h.run("openssl", "pkey", "-in", str(self.h.path(key)), "-pubout", "-passin", "pass:")
        if rc2 != 0:
            problems.append("The private key cannot be read: it must be PEM and not protected by a passphrase.")
        elif rc1 != 0 or pub_cert.strip() != pub_key.strip():
            problems.append("The private key is not the certificate's.")
        return problems

    def port_holders(self) -> List[str]:
        """What other than nginx listens on 80 or 443 here, as `port: process`."""
        rc, out = self.h.run("ss", "-Hltnp")
        found = []
        for line in out.splitlines() if rc == 0 else []:
            cols = line.split()
            local = cols[3] if len(cols) > 3 else ""
            port = local.rsplit(":", 1)[-1]
            if port in ("80", "443") and "nginx" not in line:
                who = re.search(r'users:\(\("([^"]+)"', line)
                found.append(f"{port}: {who.group(1) if who else 'another program'}")
        return sorted(set(found))

    def resolves_here(self) -> Optional[str]:
        """A warning when the domain does not point at this server, or None."""
        try:
            found = {a[4][0] for a in self.resolve(self.domain, 443, proto=socket.IPPROTO_TCP)}
        except OSError:
            return f"{self.domain} does not resolve yet: point its DNS at this server first."
        rc, out = self.h.run("hostname", "-I")
        mine = set(out.split()) if rc == 0 else set()
        if mine and not found & mine:
            return (f"{self.domain} points at {', '.join(sorted(found))}, not at an address of this server "
                    f"({', '.join(sorted(mine))}). That is right only behind NAT or a load balancer.")
        return None

    # ---- plan and apply ----------------------------------------------------------------
    def plan(self) -> dict:
        changes: List[Optional[dict]] = []
        notes = []
        if self.h.path("/usr/local/psa").is_dir():
            return self.blocked("Plesk manages this server's web server: publish Midgard through a Plesk domain's "
                                "proxy settings with its TLS certificate instead.")
        held = self.port_holders()
        if held:
            return self.blocked("Another web server already listens here (" + ", ".join(held) + "): nginx needs "
                                "ports 80 and 443. Stop it, or publish Midgard through it.")
        if self.mode == "own":
            problems = self.check_own_certificate()
            if problems:
                return self.blocked(" ".join(problems))
            cert, key = self.cert_paths()
            for dest, src, extra in ((cert, self.o["cert_file"], ""), (key, self.o["key_file"], " (root only)")):
                if self.h.read(dest) != self.h.read(src):
                    changes.append({"what": dest, "before": "(none)" if self.h.read(dest) is None else "another file",
                                    "after": f"a copy of {src}{extra}"})
        else:
            if self.o.get("acme_tos") != "yes":
                return self.blocked("A Let's Encrypt certificate needs you to accept its subscriber agreement "
                                    "(https://letsencrypt.org/repository/): PUBLISH_ACME_TOS=yes.")
            if self.h.read(self.cert_paths()[0]) is None:
                changes.append({"what": "certificate", "before": "(none)",
                                "after": f"Let's Encrypt for {self.domain}, renewed by certbot's timer"})
        have = self.h.packages()
        for p in self.packages():
            if p not in have:
                changes.append({"what": "package", "before": "(not installed)", "after": p})
        changes.append(self.file_change(SITE_FILE, self.site()))
        if self.h.read(DEBIAN_DEFAULT_SITE) is not None or self.h.path(DEBIAN_DEFAULT_SITE).is_symlink():
            changes.append({"what": DEBIAN_DEFAULT_SITE, "before": "nginx's welcome page", "after": "(removed)"})
        changes.append(self.file_change(PUBLISH_STATE, self.state()))
        other = self.other_firewall()
        if other:
            notes.append(f"{other} is on and is left alone: allow 443/tcp in it, and 80/tcp while a certificate is issued.")
        elif self.our_firewall() and "443" not in self.firewall_ports():
            ports = ", ".join(self.firewall_ports())
            changes.append({"what": FIREWALL_FILE, "before": f"allows {ports}", "after": f"allows {ports} and 443"})
        else:
            notes.append("No host firewall from mg-install: 443 and 80 are reachable as your network allows. "
                         "The firewall hardening module opens only 443, and 80 only while a certificate is issued.")
        warn = self.resolves_here()
        if warn:
            notes.append(warn)
        out = self.result(changes, f"https://{self.domain}/ serves the console and the gateway. " + " ".join(notes))
        out["url"] = f"https://{self.domain}/"
        return out

    def apply(self, j: Journal) -> None:
        want = self.packages()
        if "epel-release" in want:
            # On its own first: EPEL's packages can be found only once it is installed.
            self.add_packages(j, ["epel-release"])
            want.remove("epel-release")
        self.add_packages(j, want)
        if self.mode == "own":
            problems = self.check_own_certificate()
            if problems:
                raise PublishError(" ".join(problems))
            cert, key = self.cert_paths()
            self.h.path(TLS_DIR).mkdir(parents=True, exist_ok=True)
            os.chmod(self.h.path(TLS_DIR), 0o755)
            self.put(j, cert, self.h.text(self.o["cert_file"]) or "", 0o644)
            self.put(j, key, self.h.text(self.o["key_file"]) or "", 0o600)
        default = self.h.path(DEBIAN_DEFAULT_SITE)
        if default.is_symlink():
            j.record(self.id, {"kind": "symlink", "path": DEBIAN_DEFAULT_SITE, "target": os.readlink(default)})
            default.unlink()
        elif default.exists():
            j.keep_file(self.id, DEBIAN_DEFAULT_SITE)
            self.h.remove(DEBIAN_DEFAULT_SITE)
        self.h.path(ACME_ROOT).mkdir(parents=True, exist_ok=True)
        os.chmod(self.h.path(ACME_ROOT), 0o755)
        # publish.json first: from now on the firewall module opens 443.
        self.put(j, PUBLISH_STATE, self.state(), 0o644)
        if self.our_firewall() and not self.other_firewall():
            j.record(self.id, {"kind": "reload", "name": "midgard-firewall.service"})
            self.put(j, FIREWALL_FILE, self.firewall_rules(), 0o644)
            self.h.reload("midgard-firewall.service")
        if self.mode == "letsencrypt":
            # Port 80 first, with no 443 server yet: nginx cannot load a site whose
            # certificate does not exist.
            self.put(j, SITE_FILE, self.site().split("\nserver {\n    listen 443", 1)[0], 0o644)
            self.nginx_check()
            self.enable(j, "nginx")
            self.h.reload("nginx")
            self.issue(j)
        self.put(j, SITE_FILE, self.site(), 0o644)
        self.nginx_check()
        if self.mode == "own":
            self.enable(j, "nginx")
        j.record(self.id, {"kind": "reload", "name": "nginx"})
        self.h.reload("nginx")

    def nginx_check(self) -> None:
        rc, out = self.h.run("nginx", "-t")
        if rc != 0:
            raise PublishError(f"nginx refused the site: {out.strip()[-400:]}")

    def issue(self, j: Journal) -> None:
        args = ["certbot", "certonly", "--webroot", "-w", ACME_ROOT, "-d", self.domain,
                "--non-interactive", "--agree-tos", "--keep-until-expiring", "--cert-name", self.domain,
                "--pre-hook", certbot_hook("pre"), "--post-hook", certbot_hook("post"),
                "--deploy-hook", certbot_hook("deploy")]
        email = self.o.get("email", "").strip()
        if email:
            if not re.match(r"^[^@\s]+@[^@\s]+\.[^@\s]+$", email):
                raise PublishError(f"{email!r} is not an email address.")
            args += ["--email", email]
        else:
            args.append("--register-unsafely-without-email")
        server = self.h.env.get("MIDGARD_ACME_SERVER", "")
        if server:
            args += ["--server", server]
        j.record(self.id, {"kind": "run", "undo": ["certbot", "delete", "--non-interactive", "--cert-name", self.domain]})
        self.h.must(*args)
        for timer in ("certbot.timer", "certbot-renew.timer"):
            if self.h.run("systemctl", "cat", timer)[0] == 0:
                self.enable(j, timer)
                break


# ---- running it --------------------------------------------------------------------------


def published(host: Host) -> Optional[dict]:
    raw = host.text(PUBLISH_STATE)
    try:
        return json.loads(raw) if raw else None
    except ValueError:
        return None


def need_root(host: Host) -> None:
    if host.env.get("MIDGARD_HARDEN_ALLOW_NON_ROOT") != "1" and os.geteuid() != 0:
        raise PublishError("Publishing changes the system: run it with sudo.")


def apply(host: Host, options: Dict[str, str], say: Callable[[str], None] = print) -> dict:
    need_root(host)
    j = Journal(host, STATE_DIR)
    now = published(host)
    if now and now.get("domain") != check_domain(options.get("domain", "")):
        raise PublishError(f"Midgard is published on {now['domain']}: unpublish it first (sudo mg-install unpublish).")
    mod = Publish(host, options)
    p = mod.plan()
    if p["status"] == "blocked":
        raise PublishError(p["why"])
    if p["status"] == "done":
        say(f"Already published on https://{mod.domain}/.")
        return {"url": p["url"], "changed": False}
    j.begin([MODULE])
    try:
        mod.apply(j)
    except HardenError as e:
        undo_actions(host, j.run["modules"][MODULE], STATE_DIR)
        j.run.setdefault("undone", {})[MODULE] = True
        j.save()
        raise PublishError(f"not published, and everything is put back: {e}")
    say(f"Published: https://{mod.domain}/")
    return {"url": p["url"], "changed": True}


def undo(host: Host, say: Callable[[str], None] = print) -> bool:
    need_root(host)
    j = Journal(host, STATE_DIR)
    done = False
    for run in reversed(j.data["runs"]):
        actions = run["modules"].get(MODULE)
        if not actions or run.get("undone", {}).get(MODULE):
            continue
        undo_actions(host, actions, STATE_DIR)
        run.setdefault("undone", {})[MODULE] = True
        j.save()
        done = True
    if host.read(PUBLISH_STATE) is not None:   # left by a run that was not journalled
        host.remove(PUBLISH_STATE)
    say("Unpublished: Midgard is reached through the SSH tunnel only." if done else "Midgard is not published.")
    return done


def certificate_dates(host: Host, cert: str) -> dict:
    rc, out = host.run("openssl", "x509", "-in", str(host.path(cert)), "-noout", "-enddate", "-issuer")
    if rc != 0:
        return {"error": "the certificate cannot be read"}
    end = re.search(r"notAfter=(.+)", out)
    issuer = re.search(r"issuer=\s*(.+)", out)
    info = {"issuer": issuer.group(1).strip() if issuer else ""}
    if end:
        when = dt.datetime.strptime(end.group(1).strip().replace("  ", " "), "%b %d %H:%M:%S %Y %Z")
        when = when.replace(tzinfo=dt.timezone.utc)
        info["expires"] = when.isoformat(timespec="seconds")
        info["days_left"] = (when - dt.datetime.now(dt.timezone.utc)).days
    return info


def status(host: Host) -> dict:
    p = published(host)
    if not p:
        return {"published": False}
    return {"published": True, **p, "certificate_dates": certificate_dates(host, p["cert"])}


def hook(host: Host, which: str) -> None:
    """certbot's hooks: open port 80 in Midgard's firewall for the challenge, close it
    after, and reload nginx when a new certificate is in place. Without Midgard's
    firewall the first two do nothing."""
    if which in ("pre", "post"):
        verb = "add" if which == "pre" else "delete"
        if host.run("nft", "list", "set", "inet", "midgard_filter", "acme")[0] == 0:
            host.run("nft", verb, "element", "inet", "midgard_filter", "acme", "{ 80 }")
    elif which == "deploy":
        host.reload("nginx")


def main(argv: List[str]) -> int:
    ap = argparse.ArgumentParser(description="Publish Midgard on a domain over HTTPS.")
    ap.add_argument("command", choices=["plan", "apply", "undo", "status", "hook"])
    ap.add_argument("which", nargs="?", choices=["pre", "post", "deploy"])
    ap.add_argument("--domain", default="")
    ap.add_argument("--certificate", default="letsencrypt", choices=["letsencrypt", "own"])
    ap.add_argument("--cert-file", default="")
    ap.add_argument("--key-file", default="")
    ap.add_argument("--email", default="")
    ap.add_argument("--accept-acme-terms", action="store_true")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--root", default="/", help=argparse.SUPPRESS)
    args = ap.parse_args(argv[1:])
    host = Host(args.root)
    options = {"domain": args.domain, "certificate": args.certificate, "cert_file": args.cert_file,
               "key_file": args.key_file, "email": args.email, "acme_tos": "yes" if args.accept_acme_terms else ""}
    try:
        if args.command == "plan":
            p = Publish(host, options).plan()
            if args.json:
                print(json.dumps(p))
            else:
                print(f"{Publish.title} [{p['status']}]: {p['why']}")
                for c in p["changes"]:
                    print(f"    {c['what']}: {str(c['before']).splitlines()[0] if c['before'] else ''} -> "
                          f"{str(c['after']).splitlines()[0] if c['after'] else ''}")
            return 0 if p["status"] != "blocked" else 1
        if args.command == "apply":
            r = apply(host, options)
            if args.json:
                print(json.dumps(r))
            return 0
        if args.command == "undo":
            undo(host)
            return 0
        if args.command == "hook":
            if not args.which:
                print("publish: hook pre|post|deploy", file=sys.stderr)
                return 2
            hook(host, args.which)
            return 0
        s = status(host)
        if args.json:
            print(json.dumps(s))
        elif not s["published"]:
            print("Not published: Midgard is reached through the SSH tunnel.")
        else:
            d = s["certificate_dates"]
            print(f"Published on {s['url']} with {'a Let' + chr(39) + 's Encrypt' if s['certificate'] == 'letsencrypt' else 'your own'} "
                  f"certificate" + (f", valid until {d['expires']} ({d['days_left']} days)." if "expires" in d else "."))
        return 0
    except HardenError as e:
        print(f"publish: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
