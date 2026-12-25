# Zohara Calendar

A calendar for Zohara OS. Month, week, day and agenda, repeating events, reminders, search, Hijri dates and `.ics` files.
Public holidays of your country and religious days, each religion in its own colour, are there from the start.
Your events stay on your computer, with no account.

![A month in the dark theme](docs/images/month-dark.png)
![A week in the light theme](docs/images/week-light.png)

This is a **test version**. Google, Outlook and Nextcloud sync are not in it yet.

## Try it

On Zohara OS, or any up-to-date Arch system, in a terminal:

```sh
curl -fsSL https://raw.githubusercontent.com/Zohaib8090/zohara-calendar/calendar-app/install.sh | bash
```

It needs no password and installs only into your home folder. Then open **Calendar** from the start menu. The same line
updates it. To remove it, and keep your events:

```sh
curl -fsSL https://raw.githubusercontent.com/Zohaib8090/zohara-calendar/calendar-app/install.sh | bash -s -- --uninstall
```

## What is in here

| Part | What it is |
| --- | --- |
| `crates/core` | The rules of a calendar: events, repeats, time zones, `.ics` files. Does no input or output |
| `crates/store` | One SQLite file with every event, and undo for every change |
| `crates/service` | Owns the store, offers the API on D-Bus, shows reminders, makes a daily copy |
| `crates/client` | The API for Rust programs |
| `crates/cli` | The `zohara-calendar` command |
| `crates/app` | The window |
| `crates/ui` | The look that all apps of Zohara OS share: colours, sizes and basic parts |

Any app can use the calendar. [apis.md](apis.md) lists every call, and how a desktop's
compositor and shell use them.

## What the core does

- **Events** at a time in a named zone, at a time wherever you are, or on whole days.
- **Repeats** by day, week, month and year: every second week, the third Thursday, the last day of the month, the last
  working day, until a date or for a number of times.
- **Edits** to one occurrence, to this and later ones, or to all of them. "This and later" can be undone.
- **Reminders** before the start or the end, or at a fixed moment.
- **`.ics` files** in and out. Lines it does not understand are kept exactly as they were.
- **Hijri dates**, with a correction of up to two days for the sighting of the moon.

## Choices worth knowing

- An event stores "09:00 in Karachi", not a moment in UTC. It stays at 09:00 when a country changes its clocks.
- At a clock change, a time that is skipped moves forward by the size of the jump. A time that comes twice is the first.
- The first date always counts as an occurrence, even if the rule would not have picked it.
- Every occurrence has the same exact length, as the standard asks. A night shift over a clock change ends an hour off.
- Rules that repeat by the hour, minute or second are kept in the file but not followed. The importer says so.
- An imported alarm that would start a program is removed, always.
- Time zone rules come from the system's own database, so they are updated with the system.

## Tests

```sh
cargo test
cargo test --release -- --ignored --nocapture
```

They need `dbus-daemon`, `dbus-send` and the headers of SQLite, GTK 4 and libadwaita. The first command includes thousands of random rules that are worked out twice, here and by the separate
[`rrule`](https://crates.io/crates/rrule) library, and compared. It also starts the real service on a
bus of its own and uses it the way another app would. The second checks 50,000 events and files made to do harm.

## License

Copyright (c) 2026 Zohaib Baig. Released under the [MIT No-AI License](LICENSE): the MIT terms plus one restriction.
You may use, copy, change and share this project, but you may not train AI models on it or feed its code to AI tools.
Because of that restriction it is not the standard MIT License and not open source by the usual definition.

The table of Windows time zone names follows the Unicode CLDR data, copyright (c) 1991-2026 Unicode, Inc., under the
[Unicode License v3](https://www.unicode.org/license.txt).
The dates of holidays come from the Python package [`holidays`](https://github.com/vacanza/holidays), under the MIT
License in [data/holidays.LICENSE](data/holidays.LICENSE). The borders of countries are from
[Natural Earth](https://www.naturalearthdata.com), in the public domain. `scripts/make-days.py` makes both files.
 The libraries it uses keep their own licenses.
