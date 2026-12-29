# Zohara Calendar

A calendar for Zohara OS. Month, week, day and agenda, repeating events, reminders, search, Hijri dates and `.ics` files.
Public holidays of your country and religious days, each religion in its own colour, are there from the start.
Your events stay on your computer, with no account. If you like, it also shows the events of your Google and Outlook
calendars.

![A month in the dark theme](docs/images/month-dark.png)
![A week in the light theme](docs/images/week-light.png)

This is a **test version**. Nextcloud and other calendar servers are not in it yet.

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

## Google and Outlook

Open **Settings > Accounts** in the calendar and choose Google Calendar or Outlook. Your browser opens, you sign in there,
and your events appear. The calendar never sees your password.

- It only reads. Events from an account can be changed only there.
- It looks for changes two or three times a minute, in the calendars that you have shown, and every 15 minutes in the
  hidden ones. From Outlook you see a year back and two years ahead.
- To see a change at once, press the refresh button at the top, or F5. That works three times in a minute, and then the
  button rests.
- It asks as little of Google and Microsoft as it can: only for what has changed, at most four requests a second, and at
  slightly random times. When one of them is busy it waits as long as it is told, or longer each time.
- The sign-in is kept in the system's keyring (KWallet, GNOME Keyring or another with the Secret Service), and nowhere
  else. Without a keyring no account can be connected.
- Events go straight from Google or Microsoft to your computer. There is no server of ours in between.
- **Disconnect** removes the sign-in and the copied events from this computer. At Google it also ends the calendar's
  access to the account, so other computers with it have to sign in again. At Microsoft you can do that on
  [your account's page](https://account.live.com/consent/Manage).
- Many workplaces and schools have to allow an app before you can sign in to it.

### How many people that is enough for

Checked on 29 December 2026. Google allows a registered app 10,000 requests a minute for all of its users together, and 600
for each. One shown calendar takes about 2.5 a minute, so about 4,000 calendars can be looked at at the same moment, or
2,000 people with two each. Google recommends notices to a server instead of asking this often. Microsoft allows 1,000 a
minute for each mailbox and 780,000 for the app, which is enough for about 300,000 calendars. The two times are `OPEN` and
`CLOSED` in `crates/sync/src/accounts.rs`, for while the calendar's window is open and closed.

## What is in here

| Part | What it is |
| --- | --- |
| `crates/core` | The rules of a calendar: events, repeats, time zones, `.ics` files. Does no input or output |
| `crates/store` | One SQLite file with every event, and undo for every change |
| `crates/service` | Owns the store, offers the API on D-Bus, shows reminders, makes a daily copy |
| `crates/sync` | Signs in to Google and Outlook and fetches events. The only part that uses the internet |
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

## Building it

`scripts/package.sh` makes the file that the installer downloads. Google and Microsoft have to know an app before anybody
can sign in to it, so a build needs these in its environment:

| Name | Where it comes from |
| --- | --- |
| `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET` | A client of the type "Desktop app" in Google Cloud, with the Calendar API on |
| `MICROSOFT_CLIENT_ID` | An app registration in Microsoft Entra, public client, redirect `http://localhost` |

On GitHub they are the repository's Actions secrets. They never go into the source. Without one of them everything works,
and that service is not offered.

## Tests

```sh
cargo test
cargo test --release -- --ignored --nocapture
```

They need `dbus-daemon`, `dbus-send` and the headers of SQLite, GTK 4 and libadwaita. The first command includes thousands of random rules that are worked out twice, here and by the separate
[`rrule`](https://crates.io/crates/rrule) library, and compared. It also starts the real service on a
bus of its own and uses it the way another app would, and signs in to stand-ins for Google and Microsoft. The second checks 50,000 events and files made to do harm.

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
