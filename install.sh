#!/bin/bash
# Installs Zohara Calendar for you alone, in your home folder. No password.
#
#   curl -fsSL https://raw.githubusercontent.com/Zohaib8090/zohara-calendar/calendar-app/install.sh | bash
#
# To update, run it again. To remove it, add: -s -- --uninstall
# Your events stay in ~/.local/share/zohara/calendar, also after removing it.
set -euo pipefail

FROM="${ZOHARA_CALENDAR_FROM:-https://github.com/Zohaib8090/zohara-calendar/releases/download/calendar-test}"
FILE="zohara-calendar-x86_64.tar.gz"

DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
PROGRAMS="$HOME/.local/lib/zohara-calendar"
COMMANDS="$HOME/.local/bin"
UNITS="$DATA/systemd/user"

say() { printf '%s\n' "$*"; }
stop() { printf '%s\n' "$*" >&2; exit 1; }

# There is no user session in a container or over some remote logins.
has_systemd() { systemctl --user show-environment >/dev/null 2>&1; }

tell_desktop() {
    busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig >/dev/null 2>&1 ||
        dbus-send --session --dest=org.freedesktop.DBus / org.freedesktop.DBus.ReloadConfig >/dev/null 2>&1 || true
    update-desktop-database -q "$DATA/applications" >/dev/null 2>&1 || true
    touch "$DATA/icons/hicolor" 2>/dev/null || true
    # So that Plasma's menu shows it without signing in again.
    if command -v kbuildsycoca6 >/dev/null; then kbuildsycoca6 >/dev/null 2>&1 || true; fi
}

# Every file that installing makes, and nothing else.
files() {
    say "$PROGRAMS/zohara-calendar"
    say "$PROGRAMS/zohara-calendar-app"
    say "$PROGRAMS/zohara-calendar-service"
    say "$PROGRAMS/zohara-calendar-sync"
    say "$COMMANDS/zohara-calendar"
    say "$DATA/applications/os.zohara.Calendar.desktop"
    say "$DATA/icons/hicolor/scalable/apps/os.zohara.Calendar.svg"
    say "$DATA/dbus-1/services/os.zohara.Calendar.service"
    say "$DATA/dbus-1/services/os.zohara.Calendar1.service"
    say "$DATA/dbus-1/services/os.zohara.CalendarSync1.service"
    say "$UNITS/zohara-calendar.service"
    say "$UNITS/zohara-calendar-sync.service"
}

# Ends the programs of this installation, and of no other.
stop_programs() {
    if has_systemd; then systemctl --user stop zohara-calendar-sync.service zohara-calendar.service >/dev/null 2>&1 || true; fi
    local process
    for process in /proc/[0-9]*; do
        case "$(readlink "$process/exe" 2>/dev/null || true)" in
            "$PROGRAMS"/zohara-calendar-app* | "$PROGRAMS"/zohara-calendar-service* | "$PROGRAMS"/zohara-calendar-sync*)
                kill "${process#/proc/}" 2>/dev/null || true ;;
        esac
    done
}

uninstall() {
    if has_systemd; then systemctl --user disable zohara-calendar-sync.service zohara-calendar.service >/dev/null 2>&1 || true; fi
    stop_programs
    files | while IFS= read -r file; do rm -f -- "$file"; done
    rmdir -- "$PROGRAMS" 2>/dev/null || true
    # Copies of what the connected accounts still have.
    rm -rf -- "${XDG_CACHE_HOME:-$HOME/.cache}/zohara/calendar"
    if has_systemd; then systemctl --user daemon-reload || true; fi
    tell_desktop
    say "Calendar is removed."
    if [ -d "$DATA/zohara/calendar" ]; then
        say "Your events are still in $DATA/zohara/calendar, for when you install it again."
    fi
    if grep -q '"id"' "$DATA/zohara/calendar/accounts.json" 2>/dev/null; then
        say "The sign-ins of your connected accounts are still in the keyring. To remove those too, disconnect"
        say "the accounts in the calendar's settings before you uninstall it."
    fi
}

install_it() {
    [ "$(uname -m)" = x86_64 ] || stop "This test build is only for 64-bit Intel and AMD computers."
    local missing=()
    local libraries
    libraries="$(ldconfig -p 2>/dev/null || true)"
    has_library() { [[ "$libraries" == *"$1"* ]] || [ -e "/usr/lib/$1" ]; }
    has_library libgtk-4.so.1 || missing+=(gtk4)
    has_library libadwaita-1.so.0 || missing+=(libadwaita)
    has_library libsqlite3.so.0 || missing+=(sqlite)
    if [ ${#missing[@]} -gt 0 ]; then
        stop "Calendar needs a few system parts first. Run this, and then the installer again:
    sudo pacman -S --needed ${missing[*]}"
    fi

    WORK="$(mktemp -d)"
    trap 'rm -rf -- "$WORK"' EXIT
    say "Downloading Calendar..."
    curl -fsSL --retry 3 -o "$WORK/$FILE" "$FROM/$FILE" || stop "The download did not work. Check your connection and try again."
    curl -fsSL --retry 3 -o "$WORK/$FILE.sha256" "$FROM/$FILE.sha256" || stop "The download did not work. Try again in a minute."
    (cd "$WORK" && sha256sum --quiet -c "$FILE.sha256") >/dev/null 2>&1 ||
        stop "The download is damaged, so nothing was installed. Try again in a minute."
    tar -xzf "$WORK/$FILE" -C "$WORK"
    local new="$WORK/zohara-calendar"
    # Before anything is replaced: do they start on this computer at all?
    local program
    for program in zohara-calendar zohara-calendar-app zohara-calendar-service zohara-calendar-sync; do
        "$new/bin/$program" --version >/dev/null 2>"$WORK/why" ||
            stop "This build does not start on this computer, so nothing was installed: $(head -n 2 "$WORK/why")"
    done

    stop_programs
    mkdir -p "$PROGRAMS" "$COMMANDS" "$UNITS" "$DATA/applications" "$DATA/dbus-1/services" \
        "$DATA/icons/hicolor/scalable/apps"
    for program in zohara-calendar zohara-calendar-app zohara-calendar-service zohara-calendar-sync; do
        install -m 755 "$new/bin/$program" "$PROGRAMS/$program"
    done
    ln -sfn "$PROGRAMS/zohara-calendar" "$COMMANDS/zohara-calendar"
    install -m 644 "$new/data/os.zohara.Calendar.svg" "$DATA/icons/hicolor/scalable/apps/"
    # The path can hold any character, so it is put in without a pattern.
    fill() {
        local text
        text="$(cat "$new/data/$1.in")"
        printf '%s\n' "${text//@bindir@/"$PROGRAMS"}" >"$2/$1"
    }
    fill os.zohara.Calendar.desktop "$DATA/applications"
    fill os.zohara.Calendar.service "$DATA/dbus-1/services"
    fill os.zohara.Calendar1.service "$DATA/dbus-1/services"
    fill os.zohara.CalendarSync1.service "$DATA/dbus-1/services"
    fill zohara-calendar.service "$UNITS"
    fill zohara-calendar-sync.service "$UNITS"
    tell_desktop
    if has_systemd; then
        systemctl --user daemon-reload
        systemctl --user enable zohara-calendar.service zohara-calendar-sync.service >/dev/null 2>&1
        systemctl --user restart zohara-calendar.service ||
            stop "Calendar is installed, but its service did not start. This says why: systemctl --user status zohara-calendar"
        systemctl --user restart zohara-calendar-sync.service ||
            say "Google and Outlook accounts cannot be fetched. This says why: systemctl --user status zohara-calendar-sync"
    fi
    say "Calendar $("$PROGRAMS/zohara-calendar-service" --version | cut -d' ' -f2) is installed. Look for Calendar in the start menu."
}

main() {
    [ -n "${HOME:-}" ] || stop "There is no home folder to install into."
    case "${1:-}" in
        "") install_it ;;
        --uninstall) uninstall ;;
        *) stop "This knows only --uninstall." ;;
    esac
}

# At the very end, so that half a download does nothing.
main "$@"
