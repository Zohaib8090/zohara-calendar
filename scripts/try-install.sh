#!/bin/bash
# Installs, uses, updates and removes the calendar as a person would, on a
# system that has never seen it. Run as a normal user. $1 is how to install:
# a command line that takes the arguments of install.sh.
set -euo pipefail
install="$1"
shots="${2:-/tmp}"
check() { "$@" || { echo "FAILED: $*" >&2; exit 1; }; }
wait_for() { for _ in $(seq 100); do if "$@" >/dev/null 2>&1; then return 0; fi; sleep 0.1; done; echo "FAILED: $*" >&2; exit 1; }
name() { busctl --user status "$1" 2>/dev/null || gdbus call --session --dest org.freedesktop.DBus --object-path / --method org.freedesktop.DBus.GetNameOwner "$1"; }
window() { xdotool search --name '^Calendar$'; }

bash -c "$install"
export PATH="$HOME/.local/bin:$PATH"

# The service starts by itself when it is first needed, and remembers.
check zohara-calendar accounts
check zohara-calendar add "Try the calendar" --at "today" --remind 1h
wait_for name os.zohara.Calendar1
check test "$(stat -c %a ~/.local/share/zohara/calendar/calendar.db)" = 600

# From the start menu: the command that the menu entry has.
command -v desktop-file-validate >/dev/null && desktop-file-validate ~/.local/share/applications/os.zohara.Calendar.desktop
menu="$(sed -n 's/^Exec=\(.*\) %U$/\1/p' ~/.local/share/applications/os.zohara.Calendar.desktop)"
"$menu" 2>"$shots/app.log" &
wait_for window
sleep 2
import -window root "$shots/month.png"
xdotool key 2; sleep 1; import -window root "$shots/week.png"
xdotool key 4; sleep 1; import -window root "$shots/agenda.png"
xdotool key 2; sleep 0.5; xdotool key n; sleep 1.5; xdotool type "Typed by hand"; sleep 0.3
import -window root "$shots/form.png"
xdotool key Return; sleep 1.5
check test -n "$(zohara-calendar search 'Typed by hand' | grep -v 'Nothing found')"
xdotool key ctrl+z; sleep 1
check test -z "$(zohara-calendar search 'Typed by hand' | grep -v 'Nothing found')"
xdotool key ctrl+w; sleep 1
if window >/dev/null; then echo "FAILED: the window did not close" >&2; exit 1; fi

# Closed, it opens again when another app asks for it.
check gdbus call --session --dest os.zohara.Calendar1 --object-path /os/zohara/Calendar1 --method os.zohara.Calendar1.Show "2027-01-05"
wait_for window

# Installing again keeps the events.
bash -c "$install"
check test -n "$(zohara-calendar search 'Try the calendar' | grep -v 'Nothing found')"

bash -c "$install -s -- --uninstall" || exit 1
left="$(find ~/.local ~/.config -not -type d \( -path '*zohara-calendar*' -o -name 'os.zohara.Calendar*' \) 2>/dev/null)"
check test -z "$left"
check test -f ~/.local/share/zohara/calendar/calendar.db
if grep -v -i 'egl\|dri3\|mesa\|vulkan\|at-spi\|accessibility\|settings daemon\|portal' "$shots/app.log" | grep .; then echo "(the lines above are what the window complained about)"; fi
echo "Installed, used, updated and removed."
