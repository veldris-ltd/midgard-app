# The web console from a release: the signed midgard-console-midgard bundle, served by
# the same unprivileged nginx as console.Dockerfile, with nothing built.
#
# mg-install --release prepares the build context once mg-verify has verified the
# bundle: dist/ (the bundle, as signed, with the other apps' in folders of their own), console.nginx.conf, and
# console.security-headers.conf with its placeholders filled by console-csp.py from
# that dist/index.html. The runtime image is console.Dockerfile's, pinned to the same
# digest (tools/ci/tests/mg-install.test.sh checks that they agree). [RC-33] [RC-37]

ARG RUNTIME=nginxinc/nginx-unprivileged:stable-alpine@sha256:f5116ed4606f3eb015dd4a8e28cb9b351476dc0ad4bc6e9f93b19cec130cdf03

FROM ${RUNTIME}
COPY console.nginx.conf /etc/nginx/conf.d/default.conf
COPY console.security-headers.conf /etc/nginx/console.security-headers.conf
COPY dist/ /usr/share/nginx/html/
EXPOSE 8080
