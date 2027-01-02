#!/bin/sh
# Runs the broker with the configuration $1, and has it look Microsoft's address up again
# each minute by reloading it. HAProxy's own resolver is not used: it refuses Microsoft's
# answer as Docker's name server gives it. While names cannot be looked up, the address
# in use stays. The same file is in deploy/helm/midgard/files/. [RF-IAM-4]
haproxy -W -db -f "$1" &
broker=$!
trap 'kill -TERM "$broker"; wait "$broker"; exit 0' TERM INT USR1
while kill -0 "$broker" 2>/dev/null; do
    sleep 60 &
    wait $!
    getent hosts login.microsoftonline.com >/dev/null && kill -USR2 "$broker"
done
exit 1
