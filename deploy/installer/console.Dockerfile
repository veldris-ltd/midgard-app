# The Midgard console as a static site, for a server installed with mg-install.
# [RC-37] [NFR-SEC-1]
#
# Build context: the repository root.
#   docker build -f deploy/installer/console.Dockerfile -t midgard/console:local .
#
# The build stage installs the console's JavaScript dependencies from the pinned lock
# file (this needs the npm registry) and builds it against the gateway edge at
# http://127.0.0.1:7710, the address it has on the operator's machine through an SSH
# tunnel. GATEWAY_URL may name another edge only over https://: the console sends
# credentials and its bearer token there, and the build refuses a plaintext URL off
# loopback, as the console itself does. [VLD-ANB-MIDGARD-0014] The runtime stage serves the built files as a non-root user, read-only,
# and holds no secret: the console logs in to the gateway from the browser.
#
# Like the compose image, this is built from the checkout and is not a signed release.

ARG BUILD=node:22-bookworm-slim@sha256:de170b39439eb0e5a3444ad7d60b015614a381e10fecae2e30ec9e735122f38d
ARG RUNTIME=nginxinc/nginx-unprivileged:stable-alpine@sha256:f5116ed4606f3eb015dd4a8e28cb9b351476dc0ad4bc6e9f93b19cec130cdf03

FROM ${BUILD} AS build
WORKDIR /src
RUN corepack enable && corepack prepare pnpm@9.12.0 --activate
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml tsconfig.base.json ./
COPY sdk/ts sdk/ts
COPY ui ui
COPY products/midgard/ui products/midgard/ui
COPY products/heimdall/ui products/heimdall/ui
COPY products/mimir/ui products/mimir/ui
# The other apps to serve beside Midgard's console, of those with screens in the browser:
# mg-install names the ones it installs. Their map draws no tiles from anywhere.
ARG APPS=""
ARG GATEWAY_URL=http://127.0.0.1:7710/api/v1
RUN if ! printf '%s\n' "$GATEWAY_URL" | grep -Eq '^(https://|http://(127\.0\.0\.1|localhost|\[::1\])(:|/))'; then \
        echo "::fatal:: GATEWAY_URL=$GATEWAY_URL is a plaintext gateway URL off loopback; use https:// unless the edge is on loopback" >&2; \
        exit 1; \
    fi
COPY deploy/installer/console-apps.sh /src/console-apps.sh
RUN set -eu; \
    for app in midgard $APPS; do \
        case "$app" in midgard | heimdall | mimir) ;; *) echo "no screens for $app" >&2; exit 1 ;; esac; \
        pnpm install --frozen-lockfile --filter "@midgard/console-$app..."; \
        VITE_GATEWAY=http VITE_GATEWAY_URL="$GATEWAY_URL" VITE_HEIMDALL_TILE_SOURCE=none \
            pnpm --filter "@midgard/console-$app" build; \
    done; \
    mv products/midgard/ui/dist /src/site; \
    for app in $APPS; do mv "products/$app/ui/dist" "/src/site/$app"; done; \
    sh /src/console-apps.sh /src/site
# The content security policy admits the pages' inline scripts by their SHA-256, taken
# from the built pages themselves, so the policy cannot drift from the HTML it guards, and
# lets the page connect to the origin of the gateway URL it was built against. The
# policy lives in the security headers file every location includes.
# [VLD-ANB-MIDGARD-0085]
COPY deploy/installer/console.nginx.conf /src/console.nginx.conf
COPY deploy/installer/console.security-headers.conf /src/console.security-headers.conf
RUN node -e ' \
      const fs = require("fs"), crypto = require("crypto"); \
      const pages = [".", ...fs.readdirSync("/src/site")].map((d) => `/src/site/${d}/index.html`); \
      const html = pages.filter((p) => fs.existsSync(p)).map((p) => fs.readFileSync(p, "utf8")).join("\n"); \
      const all = [...html.matchAll(/<script(?![^>]*\bsrc=)[^>]*>([\s\S]*?)<\/script>/g)] \
        .map((m) => "\x27sha256-" + crypto.createHash("sha256").update(m[1]).digest("base64") + "\x27"); \
      const hashes = [...new Set(all)]; \
      const gateway = new URL(process.env.GATEWAY_URL).origin; \
      if (!/^https?:[/][/][A-Za-z0-9.:\[\]-]+$/.test(gateway)) \
        throw new Error("unexpected gateway origin " + gateway); \
      const conf = fs.readFileSync("/src/console.security-headers.conf", "utf8") \
        .replaceAll("__INLINE_SCRIPTS__", hashes.join(" ")).replaceAll("__GATEWAY_ORIGIN__", gateway); \
      fs.writeFileSync("/src/console.security-headers.conf", conf); \
      console.log("gateway origin admitted:", gateway); \
      console.log("inline scripts admitted:", hashes.length);'

FROM ${RUNTIME}
COPY --from=build /src/console.nginx.conf /etc/nginx/conf.d/default.conf
COPY --from=build /src/console.security-headers.conf /etc/nginx/console.security-headers.conf
COPY --from=build /src/site/ /usr/share/nginx/html/
EXPOSE 8080
