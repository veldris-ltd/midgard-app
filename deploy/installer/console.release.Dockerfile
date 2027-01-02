# The web console from a release: the signed midgard-console-midgard bundle, served by
# the same unprivileged nginx as console.Dockerfile, with nothing built.
#
# mg-install --release prepares the build context once mg-verify has verified the
# bundle: dist/ (the bundle, as signed, with the other apps' in folders of their own),
# console.main.nginx.conf, console.nginx.conf, and
# console.security-headers.conf with its placeholders filled by console-csp.py from
# that dist/index.html. The runtime image is console.Dockerfile's, pinned to the same
# digest (tools/ci/tests/mg-install.test.sh checks that they agree). [RC-33] [RC-37]

ARG RUNTIME=nginx:1.30.9-alpine-slim@sha256:2192246648c6f5e77d39051cc572201eca0eb006a4bad0347eeab4768415b682

FROM ${RUNTIME}
COPY console.main.nginx.conf /etc/nginx/nginx.conf
COPY console.nginx.conf /etc/nginx/conf.d/default.conf
COPY console.security-headers.conf /etc/nginx/console.security-headers.conf
COPY dist/ /usr/share/nginx/html/
USER 101:101
EXPOSE 8080
