"""The console's security headers for a built console, with no Node.

    python3 -I console-csp.py INDEX_HTML... HEADERS_TEMPLATE GATEWAY_URL > headers.conf

The same as the node step in console.Dockerfile, for mg-install --release, which
serves the release's signed console bundle and builds nothing: __INLINE_SCRIPTS__
becomes the SHA-256 of each inline <script> in the pages, each app's, and __GATEWAY_ORIGIN__ the
origin of the gateway URL the console was built against. A URL that is not plain
http(s) to a host, or plaintext http off loopback, is refused, as the image refuses
it. [RC-37] [NFR-SEC-1]
"""

import base64
import hashlib
import re
import sys
from urllib.parse import urlsplit

# An inline script: a <script> element with no src attribute.
INLINE = re.compile(r"<script(?![^>]*\bsrc=)[^>]*>(.*?)</script>", re.S)
ORIGIN = re.compile(r"^https?://[A-Za-z0-9.:\[\]-]+$")
LOOPBACK = {"127.0.0.1", "localhost", "::1"}


def hashes(html: str) -> list[str]:
    found = [
        "'sha256-" + base64.b64encode(hashlib.sha256(m.group(1).encode()).digest()).decode() + "'"
        for m in INLINE.finditer(html)
    ]
    return list(dict.fromkeys(found))


def origin(url: str) -> str:
    parts = urlsplit(url)
    if parts.scheme == "http" and parts.hostname not in LOOPBACK:
        raise ValueError(f"{url} is a plaintext gateway URL off loopback")
    found = f"{parts.scheme}://{parts.netloc}"
    if parts.scheme not in ("http", "https") or not ORIGIN.match(found):
        raise ValueError(f"unexpected gateway origin {found}")
    return found


def render(html: str, template: str, gateway_url: str) -> str:
    return template.replace("__INLINE_SCRIPTS__", " ".join(hashes(html))).replace(
        "__GATEWAY_ORIGIN__", origin(gateway_url)
    )


def main(argv: list[str]) -> int:
    if len(argv) < 4:
        print(__doc__.strip().splitlines()[2].strip(), file=sys.stderr)
        return 2
    html = ""
    for page in argv[1:-2]:
        with open(page, encoding="utf-8") as f:
            html += f.read() + "\n"
    with open(argv[-2], encoding="utf-8") as f:
        template = f.read()
    try:
        sys.stdout.write(render(html, template, argv[-1]))
    except ValueError as e:
        print(f"console-csp: {e}", file=sys.stderr)
        return 1
    print(f"console-csp: {len(hashes(html))} inline script(s) admitted", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
