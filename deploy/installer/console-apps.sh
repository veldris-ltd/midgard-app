#!/bin/sh
# Write SITE/apps.json: the apps whose screens this console site holds, for the app
# switcher in each. [RC-37]
#
#   sh console-apps.sh SITE
#
# Midgard's screens are the site itself; another app's are the folder of its name. The
# switcher offers an app only when it is listed here and the gateway serves it too.
set -eu
site="$1"
[ -s "$site/index.html" ] || { echo "console-apps: $site holds no console" >&2; exit 1; }
apps='"midgard"'
for app in heimdall forge mimir bifrost; do
    [ -s "$site/$app/index.html" ] && apps="$apps, \"$app\""
done
printf '{ "apps": [%s] }\n' "$apps" > "$site/apps.json"
