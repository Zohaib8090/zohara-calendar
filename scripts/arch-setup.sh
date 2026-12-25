#!/bin/bash
# Makes a bare Arch container into a small desktop. Run as root.
set -euo pipefail
pacman -Syu --noconfirm --needed gtk4 libadwaita sqlite curl dbus glib2 xorg-server-xvfb xdotool imagemagick \
    inter-font breeze-icons desktop-file-utils >/dev/null
useradd -m tester
install -d -o tester -m 700 /tmp/run-tester
install -d -o tester /tmp/shots
