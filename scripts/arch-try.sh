#!/bin/bash
# Runs try-install.sh as a person on a small desktop, in a container.
# $1 is the line that installs, $2 where from, if not from the internet.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
export XDG_RUNTIME_DIR=/tmp/run-tester DISPLAY=:9 GSK_RENDERER=cairo LANG=C.UTF-8
if [ -n "${2:-}" ]; then export ZOHARA_CALENDAR_FROM="$2"; fi
Xvfb :9 -screen 0 1240x800x24 >/dev/null 2>&1 &
sleep 1
# shellcheck disable=SC2016 # The inner shell is the one to fill these in.
# Plasma's icons, because that is what Zohara OS has.
setpriv --reuid tester --regid tester --init-groups env HOME=/home/tester USER=tester bash -c '
    cd ~ && mkdir -p .config/gtk-4.0
    printf "[Settings]\ngtk-icon-theme-name=breeze\ngtk-font-name=Inter 11\n" >.config/gtk-4.0/settings.ini
    dbus-run-session -- "$0" "$1" /tmp/shots' "$here/try-install.sh" "$1"
