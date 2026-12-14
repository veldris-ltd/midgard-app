"""Tests for publish.py: the domain check, the nginx site, plan, apply and unpublish, the
firewall's ports, the owner's certificate and certbot's hooks.

Each test builds a server in a temporary folder and a stand-in for its commands (the
hardening tests' FakeSystem, with nginx and certbot added). The owner's-certificate tests
make real certificates with openssl, and are skipped where it is missing. Nothing on the
machine running the tests is touched.

    python3 -I deploy/installer/test_publish.py              [RC-33] [NFR-SEC-1]
"""

import json
import os
import shutil
import socket
import stat
import subprocess
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import harden  # noqa: E402
import publish  # noqa: E402
from test_harden import Base, FakeSystem, put, read  # noqa: E402

DOMAIN = "midgard.example.org"
OPENSSL = shutil.which("openssl")


class FakeServer(FakeSystem):
    """The hardening tests' system, with nginx, certbot and openssl."""

    def __init__(self, root, family="debian"):
        super().__init__(root, family)
        self.available |= {"nginx", "certbot", "epel-release"}
        self.nginx_ok = True
        self.certbot_ok = True
        self.nft_set = False

    def __call__(self, args, stdin=None):
        cmd = args[0]
        if args[:2] == ["sh", "-c"] and args[2] == "command -v openssl":
            return (0, "") if OPENSSL else (1, "")
        if cmd == "openssl" and OPENSSL:
            self.calls.append(args)
            done = subprocess.run(args, capture_output=True, text=True)
            return done.returncode, done.stdout + done.stderr
        if cmd == "nginx":
            self.calls.append(args)
            return (0, "syntax is ok") if self.nginx_ok else (1, "nginx: [emerg] unknown directive")
        if cmd == "certbot":
            self.calls.append(args)
            if args[1] == "certonly":
                if not self.certbot_ok:
                    return 1, "Challenge failed for domain"
                live = os.path.join(self.root, "etc/letsencrypt/live", DOMAIN)
                os.makedirs(live, exist_ok=True)
                for name in ("fullchain.pem", "privkey.pem"):
                    with open(os.path.join(live, name), "w") as f:
                        f.write("pem\n")
            return 0, ""
        if cmd == "ss":
            self.calls.append(args)
            return 0, getattr(self, "listening", "LISTEN 0 4096 0.0.0.0:22 0.0.0.0:* users:((\"sshd\",pid=1,fd=3))\n")
        if cmd == "hostname":
            self.calls.append(args)
            return 0, "203.0.113.7 10.0.0.2\n"
        if cmd == "nft" and args[1:3] == ["list", "set"]:
            self.calls.append(args)
            return (0, "") if self.nft_set else (1, "No such file or directory")
        if cmd == "systemctl" and args[1] == "cat":
            self.calls.append(args)
            return (0, "") if args[2] == "certbot.timer" else (1, "")
        return super().__call__(args, stdin)


class PublishBase(Base):
    def setUp(self):
        super().setUp()
        self.sys = FakeServer(self.root, self.family)
        self.host = harden.Host(self.root, self.sys, self.env)
        os.makedirs(os.path.join(self.root, "etc/nginx/sites-available"))
        os.makedirs(os.path.join(self.root, "etc/nginx/sites-enabled"))
        put(self.root, "/etc/nginx/sites-available/default", "server { listen 80 default_server; }\n")
        os.symlink("/etc/nginx/sites-available/default", os.path.join(self.root, "etc/nginx/sites-enabled/default"))
        put(self.root, "/proc/net/if_inet6", "00000000000000000000000000000001 01 80 10 80       lo\n")
        publish.Publish.resolve = staticmethod(lambda *a, **k: [(socket.AF_INET, 0, 0, "", ("203.0.113.7", 443))])
        self.addCleanup(setattr, publish.Publish, "resolve", staticmethod(socket.getaddrinfo))

    def options(self, **more):
        return {"domain": DOMAIN, "certificate": "letsencrypt", "acme_tos": "yes", **more}

    def publish(self, **more):
        said = []
        return publish.apply(self.host, self.options(**more), say=said.append), said

    def certbot(self):
        return [c for c in self.sys.calls if c[0] == "certbot" and c[1] == "certonly"]

    def snapshot(self):
        out = {}
        for d, _, files in os.walk(self.root):
            for f in files:
                p = os.path.join(d, f)
                out[p] = open(p, "rb").read() if not os.path.islink(p) else ("link", os.readlink(p))
            for f in os.listdir(d):
                p = os.path.join(d, f)
                if os.path.islink(p):
                    out[p] = ("link", os.readlink(p))
        return out


class Domain(unittest.TestCase):
    def test_a_domain_name_passes_lowercased_without_its_final_dot(self):
        for given, want in (("midgard.example.org", "midgard.example.org"), ("Midgard.Example.ORG.", "midgard.example.org"),
                            ("a-b.c-d.example", "a-b.c-d.example"), ("xn--bcher-kva.example", "xn--bcher-kva.example")):
            self.assertEqual(publish.check_domain(given), want)

    def test_anything_else_is_refused_before_it_reaches_nginx_or_certbot(self):
        for bad in ("", "localhost", "203.0.113.7", "::1", "-a.example", "a-.example", "a..example", "example.123",
                    "midgard.example.org; include /etc/shadow", "midgard.example.org\nserver {", "a b.example",
                    "midgard.example.org/x", "*.example.org", "a" * 64 + ".example", ("a" * 60 + ".") * 5 + "example"):
            with self.assertRaises(publish.PublishError, msg=bad):
                publish.check_domain(bad)


class Site(unittest.TestCase):
    def setUp(self):
        self.site = publish.nginx_site(DOMAIN, "/c/fullchain.pem", "/c/privkey.pem", ipv6=True)

    def test_tls_is_1_2_and_1_3_only_with_hsts_and_no_session_tickets(self):
        self.assertIn("ssl_protocols TLSv1.2 TLSv1.3;", self.site)
        self.assertNotIn("TLSv1.1", self.site)
        self.assertIn('add_header Strict-Transport-Security "max-age=63072000" always;', self.site)
        self.assertIn("ssl_session_tickets off;", self.site)
        self.assertEqual(self.site.count("server_tokens off;"), 2)

    def test_the_console_and_the_gateway_share_one_origin(self):
        self.assertIn("location /api/v1/ {\n        proxy_pass http://127.0.0.1:7710;", self.site)
        self.assertIn("location / {\n        proxy_pass http://127.0.0.1:5173;", self.site)
        self.assertIn(f"server_name {DOMAIN};", self.site)

    def test_the_client_address_replaces_whatever_the_client_sent(self):
        self.assertIn("proxy_set_header X-Forwarded-For $remote_addr;", self.site)
        self.assertNotIn("$proxy_add_x_forwarded_for", self.site)

    def test_port_80_serves_only_the_challenge_and_a_redirect(self):
        http = self.site.split("\nserver {\n    listen 443", 1)[0]
        self.assertIn(f"root {publish.ACME_ROOT};", http)
        self.assertIn(f"return 301 https://{DOMAIN}$request_uri;", http)
        self.assertNotIn("proxy_pass", http)

    def test_ipv6_is_listened_on_only_where_the_host_has_it(self):
        self.assertIn("listen [::]:443 ssl;", self.site)
        v4 = publish.nginx_site(DOMAIN, "/c", "/k", ipv6=False)
        self.assertNotIn("[::]", v4)


class Plan(PublishBase):
    def test_a_plan_changes_nothing(self):
        before = self.snapshot()
        p = publish.Publish(self.host, self.options()).plan()
        self.assertEqual(p["status"], "ready")
        self.assertEqual(self.snapshot(), before)
        self.assertEqual([c for c in self.sys.calls if c[0] in ("apt-get", "dnf", "certbot")], [])
        whats = [c["what"] for c in p["changes"]]
        self.assertIn(publish.SITE_FILE, whats)
        self.assertIn(publish.DEBIAN_DEFAULT_SITE, whats)
        self.assertEqual(p["url"], f"https://{DOMAIN}/")

    def test_lets_encrypt_waits_for_its_terms_to_be_accepted(self):
        p = publish.Publish(self.host, self.options(acme_tos="")).plan()
        self.assertEqual(p["status"], "blocked")
        self.assertIn("subscriber agreement", p["why"])
        with self.assertRaises(publish.PublishError):
            publish.apply(self.host, self.options(acme_tos=""))
        self.assertIsNone(read(self.root, publish.SITE_FILE))

    def test_a_domain_pointing_elsewhere_is_said(self):
        publish.Publish.resolve = staticmethod(lambda *a, **k: [(socket.AF_INET, 0, 0, "", ("198.51.100.9", 443))])
        p = publish.Publish(self.host, self.options()).plan()
        self.assertIn("points at 198.51.100.9", p["why"])

    def test_another_web_server_on_80_or_443_blocks_it(self):
        self.sys.listening = ('LISTEN 0 511 0.0.0.0:443 0.0.0.0:* users:(("apache2",pid=9,fd=4))\n'
                              'LISTEN 0 511 [::]:80 [::]:* users:(("apache2",pid=9,fd=3))\n')
        p = publish.Publish(self.host, self.options()).plan()
        self.assertEqual(p["status"], "blocked")
        self.assertIn("443: apache2", p["why"])
        self.sys.listening = 'LISTEN 0 511 0.0.0.0:443 0.0.0.0:* users:(("nginx",pid=9,fd=4))\n'
        self.assertEqual(publish.Publish(self.host, self.options()).plan()["status"], "ready", "nginx itself is fine")

    def test_plesk_is_left_to_publish_it_itself(self):
        os.makedirs(os.path.join(self.root, "usr/local/psa"))
        p = publish.Publish(self.host, self.options()).plan()
        self.assertEqual(p["status"], "blocked")
        self.assertIn("Plesk", p["why"])

    def test_another_firewall_is_left_alone_and_named(self):
        real = self.sys.__call__
        self.sys.__class__ = type("WithUfw", (FakeServer,), {
            "__call__": lambda s, a, stdin=None: (0, "Status: active\n") if a[0] == "ufw" else real(a, stdin)})
        p = publish.Publish(self.host, self.options()).plan()
        self.assertIn("ufw is on and is left alone", p["why"])


class ApplyAndUnpublish(PublishBase):
    def test_lets_encrypt_publish_writes_the_site_and_issues_the_certificate(self):
        r, said = self.publish()
        self.assertTrue(r["changed"])
        site = read(self.root, publish.SITE_FILE)
        self.assertIn(f"ssl_certificate /etc/letsencrypt/live/{DOMAIN}/fullchain.pem;", site)
        self.assertFalse(os.path.lexists(os.path.join(self.root, publish.DEBIAN_DEFAULT_SITE.lstrip("/"))))
        self.assertTrue({"nginx", "certbot"} <= self.sys.packages)
        [cb] = self.certbot()
        self.assertEqual(cb[cb.index("-d") + 1], DOMAIN)
        self.assertIn("--register-unsafely-without-email", cb)
        self.assertIn("--agree-tos", cb)
        for h in ("pre", "post", "deploy"):
            self.assertTrue(cb[cb.index(f"--{h}-hook") + 1].endswith(f"publish.py hook {h}"))
        state = json.loads(read(self.root, harden.PUBLISH_STATE))
        self.assertEqual(state["url"], f"https://{DOMAIN}/")
        self.assertIn("certbot.timer", self.sys.enabled)
        self.assertIn(["nginx", "-t"], self.sys.calls)

    def test_the_email_and_a_test_acme_server_are_passed_to_certbot(self):
        self.env["MIDGARD_ACME_SERVER"] = "https://acme-staging-v02.api.letsencrypt.org/directory"
        self.host = harden.Host(self.root, self.sys, self.env)
        self.publish(email="ops@example.org")
        [cb] = self.certbot()
        self.assertEqual(cb[cb.index("--email") + 1], "ops@example.org")
        self.assertIn("--server", cb)
        with self.assertRaises(publish.PublishError):
            publish.Publish(self.host, self.options(email="not an address")).issue(harden.Journal(self.host, publish.STATE_DIR))

    def test_unpublish_puts_the_server_back_as_it_was(self):
        before_links = os.readlink(os.path.join(self.root, publish.DEBIAN_DEFAULT_SITE.lstrip("/")))
        packages = set(self.sys.packages)
        self.publish()
        self.assertTrue(publish.undo(self.host, say=lambda s: None))
        self.assertIsNone(read(self.root, publish.SITE_FILE))
        self.assertIsNone(read(self.root, harden.PUBLISH_STATE))
        self.assertEqual(os.readlink(os.path.join(self.root, publish.DEBIAN_DEFAULT_SITE.lstrip("/"))), before_links)
        self.assertEqual(self.sys.packages, packages)
        self.assertIn(["certbot", "delete", "--non-interactive", "--cert-name", DOMAIN], self.sys.calls)
        self.assertFalse(publish.undo(self.host, say=lambda s: None), "a second unpublish has nothing to do")

    def test_a_refused_site_puts_everything_back(self):
        self.sys.nginx_ok = False
        packages = set(self.sys.packages)
        with self.assertRaises(publish.PublishError) as e:
            self.publish()
        self.assertIn("put back", str(e.exception))
        self.assertIsNone(read(self.root, publish.SITE_FILE))
        self.assertIsNone(read(self.root, harden.PUBLISH_STATE))
        self.assertTrue(os.path.islink(os.path.join(self.root, publish.DEBIAN_DEFAULT_SITE.lstrip("/"))))
        self.assertEqual(self.sys.packages, packages)

    def test_a_failed_challenge_puts_everything_back(self):
        self.sys.certbot_ok = False
        with self.assertRaises(publish.PublishError):
            self.publish()
        self.assertIsNone(read(self.root, publish.SITE_FILE))
        self.assertIsNone(read(self.root, harden.PUBLISH_STATE))

    def test_publishing_again_changes_nothing_and_another_domain_is_refused(self):
        self.publish()
        r, said = self.publish()
        self.assertFalse(r["changed"])
        with self.assertRaises(publish.PublishError) as e:
            publish.apply(self.host, {**self.options(), "domain": "other.example.org"})
        self.assertIn("unpublish it first", str(e.exception))

    def test_the_journal_is_root_only(self):
        self.publish()
        d = os.path.join(self.root, publish.STATE_DIR.lstrip("/"))
        self.assertEqual(stat.S_IMODE(os.stat(d).st_mode), 0o700)


class RedHat(PublishBase):
    family = "redhat"

    def test_certbot_comes_from_epel(self):
        self.publish()
        self.assertTrue({"nginx", "epel-release", "certbot"} <= self.sys.packages)
        publish.undo(self.host, say=lambda s: None)
        self.assertFalse({"nginx", "epel-release", "certbot"} & self.sys.packages)


class Firewall(PublishBase):
    RULES_BEFORE = None

    def setUp(self):
        super().setUp()
        rules = harden.Firewall(self.host, {"open_ports": "8443"}).rules()
        put(self.root, harden.FIREWALL_FILE, rules)
        self.RULES_BEFORE = rules

    def test_publishing_opens_443_and_keeps_every_port_open_now(self):
        self.publish()
        rules = read(self.root, harden.FIREWALL_FILE)
        self.assertIn("tcp dport { 22, 443, 2222, 8443 } accept", rules)
        self.assertIn("tcp dport @acme accept", rules)
        self.assertIn(["systemctl", "reload-or-restart", "midgard-firewall.service"], self.sys.calls)

    def test_unpublishing_puts_the_rules_back_byte_for_byte(self):
        self.publish()
        publish.undo(self.host, say=lambda s: None)
        self.assertEqual(read(self.root, harden.FIREWALL_FILE), self.RULES_BEFORE)

    def test_the_firewall_module_itself_opens_443_while_published(self):
        self.assertNotIn("443", harden.Firewall(self.host, {}).rules())
        self.publish()
        self.assertIn("tcp dport { 22, 443, 2222 } accept", harden.Firewall(self.host, {}).rules())

    def test_port_80_is_opened_only_between_certbots_hooks(self):
        self.sys.nft_set = True
        publish.hook(self.host, "pre")
        publish.hook(self.host, "post")
        self.assertIn(["nft", "add", "element", "inet", "midgard_filter", "acme", "{ 80 }"], self.sys.calls)
        self.assertIn(["nft", "delete", "element", "inet", "midgard_filter", "acme", "{ 80 }"], self.sys.calls)

    def test_without_midgards_firewall_the_hooks_change_nothing(self):
        publish.hook(self.host, "pre")
        self.assertFalse([c for c in self.sys.calls if c[:2] == ["nft", "add"]])


@unittest.skipUnless(OPENSSL, "openssl is not installed")
class OwnCertificate(PublishBase):
    def make(self, name, days=90, key_of=None):
        d = os.path.join(self.root, "home/alice")
        os.makedirs(d, exist_ok=True)
        cert, key = os.path.join(d, f"{name}-{days}.crt"), os.path.join(d, f"{name}-{days}.key")
        subprocess.run([OPENSSL, "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                        "-keyout", key, "-out", cert, "-days", str(days), "-subj", f"/CN={name}",
                        "-addext", f"subjectAltName=DNS:{name}"], check=True, capture_output=True)
        rel = lambda p: "/" + os.path.relpath(p, self.root).replace(os.sep, "/")  # noqa: E731
        return rel(cert), rel(key_of or key)

    def own(self, cert, key):
        return {"certificate": "own", "cert_file": cert, "key_file": key, "acme_tos": ""}

    def test_the_owners_certificate_is_copied_with_its_key_root_only(self):
        cert, key = self.make(DOMAIN)
        self.publish(**self.own(cert, key))
        crt = os.path.join(self.root, publish.TLS_DIR.lstrip("/"), f"{DOMAIN}.crt")
        k = os.path.join(self.root, publish.TLS_DIR.lstrip("/"), f"{DOMAIN}.key")
        self.assertEqual(open(crt).read(), read(self.root, cert))
        self.assertEqual(stat.S_IMODE(os.stat(k).st_mode), 0o600)
        self.assertEqual(self.certbot(), [])
        self.assertNotIn("certbot", self.sys.packages)
        s = publish.status(self.host)
        self.assertTrue(s["published"])
        self.assertGreater(s["certificate_dates"]["days_left"], 80)

    def test_a_certificate_for_another_name_is_refused(self):
        cert, key = self.make("other.example.org")
        p = publish.Publish(self.host, self.options(**self.own(cert, key))).plan()
        self.assertEqual(p["status"], "blocked")
        self.assertIn(f"does not name {DOMAIN}", p["why"])

    def test_a_key_that_is_not_the_certificates_is_refused(self):
        _, other_key = self.make(DOMAIN, days=91)
        cert, _ = self.make(DOMAIN)
        p = publish.Publish(self.host, self.options(**self.own(cert, other_key))).plan()
        self.assertEqual(p["status"], "blocked")
        self.assertIn("not the certificate's", p["why"])

    def test_a_certificate_about_to_expire_is_refused(self):
        cert, key = self.make(DOMAIN, days=3)
        p = publish.Publish(self.host, self.options(**self.own(cert, key))).plan()
        self.assertIn("expires within 14 days", p["why"])

    def test_missing_files_are_named(self):
        p = publish.Publish(self.host, self.options(**self.own("/nope.crt", "/nope.key"))).plan()
        self.assertIn("/nope.crt cannot be read", p["why"])


if __name__ == "__main__":
    unittest.main()
