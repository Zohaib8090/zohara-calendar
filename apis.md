# The APIs of Zohara Calendar

Every program on Zohara OS can use the calendar: read it, add to it, or open it. Zohara's own calendar app uses exactly
these calls and nothing else. This file lists all of them.

| API | What it is for |
| --- | --- |
| [`os.zohara.Calendar1`](#methods) | Events, calendars, holidays, reminders and undo, for every program |
| [`os.zohara.Calendar1.Manager`](#manager) | Settings and permissions, for the calendar's own programs |
| [`os.zohara.CalendarSync1`](#accounts) | Connected Google and Outlook accounts, for the calendar's own programs |
| [`os.zohara.Calendar`](#the-app) | The window: bring it up, open a day, an event or a form |
| [`zohara-calendar`](#the-command) | The same from a terminal or a script |
| [`zohara-calendar-client`](#rust) | The same as a Rust crate |

Building the compositor or the shell? Start at [For the compositor and the shell](#for-the-compositor-and-the-shell).

All of it is D-Bus on the session bus. The name and interface are `os.zohara.Calendar1`, the object is
`/os/zohara/Calendar1`. The service starts by itself when it is first called. The `1` is the version: a change that would
break programs becomes `os.zohara.Calendar2`, and this one stays. New fields and new methods can appear in `1`, so ignore
fields that you do not know.

## A first event

From a terminal:

```sh
busctl --user --timeout=130 call os.zohara.Calendar1 /os/zohara/Calendar1 os.zohara.Calendar1 RequestAccess s add
busctl --user call os.zohara.Calendar1 /os/zohara/Calendar1 os.zohara.Calendar1 CreateEvent 'sa{sv}' "" 2 \
    title s "Dentist" \
    start s "2027-01-05T16:00:00[Asia/Karachi]"
```

In Python, with `dasbus`:

```python
from dasbus.connection import SessionMessageBus
from dasbus.typing import get_variant, Str

calendar = SessionMessageBus().get_proxy("os.zohara.Calendar1", "/os/zohara/Calendar1")
calendar.RequestAccess("add", timeout=130_000)
id, revision = calendar.CreateEvent("", {
    "title": get_variant(Str, "Dentist"),
    "start": get_variant(Str, "2027-01-05T16:00:00[Asia/Karachi]"),
})
```

## Permission

| Level  | The program can                                                    |
| ------ | ------------------------------------------------------------------ |
| (none) | Open the calendar, or a filled-in form that the person saves       |
| `add`  | Add events, without seeing any                                     |
| `busy` | See when the person is busy, not why                               |
| `read` | See everything                                                     |
| `full` | See, add, change and delete everything                             |

Call `RequestAccess(level)` first. The person is asked once, in a pop-up, and the answer is remembered. The call returns
when they have answered, so give it more than two minutes before timing out. Ask for the smallest level that does the job.

**Zohara's own desktop** is not asked about: a program at `/usr/bin/zohara-…`, where only the package manager can put it,
has `read` from its first call. The person sees it in the calendar's settings, under Apps, and can switch it off there.

**What this protects, and what it does not.** An app in a Flatpak sandbox cannot get around it. A normal program runs with
all the rights of the person who started it, so it could also read the calendar's file directly. Linux works that way for
every program; the question is a courtesy there, not a wall. A script is known by the program that runs it, so allowing
one Python script allows them all.

A Flatpak app needs `--talk-name=os.zohara.Calendar1` in its manifest.

## Times

- `2027-01-05` is a whole day.
- `2027-01-05T16:00:00[Asia/Karachi]` is a time in a zone. This is what most events should use.
- `2027-01-05T16:00:00` is a time wherever the person is, such as "wake up at 7".

An event that ends on a whole day ends at the start of the day *after* its last one: a trip from the 5th to the 7th has
`start` `2027-01-05` and `end` `2027-01-08`. Windows of time in calls are in seconds since 1970.

## Methods

The interface `os.zohara.Calendar1`.

**Open the window.** None of these need permission.

| Method | What it does |
| --- | --- |
| `Show(s date)` | Opens the calendar on a day, such as `2027-01-05`; empty is today |
| `OpenEvent(s id, s occurrence)` | Opens it at an event, with its details |
| `Compose(a{sv} event)` | Opens a filled-in form, which the person can save |

**Permission**

| Method | What it does |
| --- | --- |
| `RequestAccess(s level)` | Asks the person |
| `Access() → as` | The levels this program has |

**Read**

| Method | Needs | What it does |
| --- | --- | --- |
| `ListCalendars() → aa{sv}` | read | Calendars, those of holidays last |
| `GetInstances(x start, x end, as calendars) → aa{sv}, b` | read | What happens in a window, repeats worked out. No calendars means all that are not hidden. The second value is false if there was too much to show |
| `GetNext(u limit) → aa{sv}` | read | What is going on now and what comes next, in order, up to a year ahead. What has `background` is there only until it begins, or Ramadan would be the next event for a month |
| `GetDays(s first, s last) → a(suas)` | read | The days that have something on them: the date, how much, and up to four of its colours. Made for the dots in a small month. What has `background` counts on its first day only |
| `GetEvent(s id, s occurrence) → a{sv}` | read | Everything about an event, on one of its days. An empty occurrence means the first |
| `Search(s text, u limit) → aa{sv}` | read | Events with all the words in title, place or notes, and holidays by name, the next ones first |
| `FreeBusy(x start, x end) → a(xx)` | busy | Times that are taken. Holidays take none |

**Change**

| Method | Needs | What it does |
| --- | --- | --- |
| `CreateEvent(s calendar, a{sv} event) → s id, t revision` | add | An empty calendar means the default one |
| `UpdateEvent(s id, s occurrence, s scope, t revision, a{sv} changes) → s id, t revision` | full | Changes only the fields given |
| `DeleteEvent(s id, s occurrence, s scope, t revision) → t` | full | |
| `CreateCalendar(a{sv}) → s id, t` | full | |
| `UpdateCalendar(s id, a{sv}) → t` | full | |
| `DeleteCalendar(s id) → t` | full | With its events. The last calendar cannot be deleted |

**Files**

| Method | Needs | What it does |
| --- | --- | --- |
| `PreviewIcs(ay file) → a{sv}` | read | What importing a file would do |
| `ImportIcs(s calendar, ay file) → a{sv}` | full | Adds new events, updates older versions, skips the rest |
| `ExportIcs(s calendar) → ay` | read | |

Both reports have `name`, `added`, `updated`, `unchanged` (`u`), `titles`, `notes` (`as`) and `revision` (`t`).

**Undo**

| Method | Needs | What it does |
| --- | --- | --- |
| `Undo(t revision) → t` | full | Takes back a change. Undoing an undo is redo |
| `ListChanges(u limit) → aa{sv}` | read | The last changes, newest first |
| `ListDeleted() → aa{sv}` | read | Events that `Undo` can bring back |

A change has `revision` (`t`), `at` (`x`), `app`, `what`, and for deleted events `title` and `start`.

**Reminders**

| Method | Needs | What it does |
| --- | --- | --- |
| `SnoozeReminder(s id, s occurrence, u minutes)` | full | |
| `DismissReminder(s id, s occurrence)` | full | |

**Property:** `Version` (`s`), the version of the service, such as `0.3.1`.

### Repeating events

`occurrence` names one day of a repeating event. Take it from `GetInstances`; it stays the same when that day is moved.
`scope` says how far a change goes: `this` day, this and the `following` ones, or `all`. The `start` and `end` you give are
those of the occurrence you name, and the others move by as much. `following` splits the series in two, so it can answer
with a new id. For events that do not repeat, leave `occurrence` empty and use `all`.

### Two programs at once

Every event has a `revision`. Send back the one you read. If something else changed the event since, the call fails with
`Conflict` and nothing is overwritten: read it again and decide. Send `0` to skip the check.

Every change answers with a new revision. Keep it: `Undo(revision)` takes exactly that change back, for 30 days, as long as
nothing was built on top of it.

## Holidays and religious days

They come from the same calls as events, with no work for you: `GetInstances`, `GetNext`, `GetDays`, `GetEvent` and
`Search` have them. `ListCalendars` shows each kind as a calendar of its own:

| Calendar id | What is in it | Colour |
| --- | --- | --- |
| `holidays` | Public holidays of the country | `#ef6f82` |
| `religion-islam` | Islamic days | `#3fae5c`, green |
| `religion-christian` | Christian days | `#a98bf0`, purple |
| `religion-hindu` | Hindu days | `#ffa94d`, saffron |
| `religion-jewish` | Jewish days | `#5aa9e6`, blue |
| `religion-buddhist` | Buddhist days | `#e6c53a`, yellow |
| `religion-sikh` | Sikh days | `#f27a30`, deep saffron |

A public holiday that belongs to a religion has the colour of that religion. The colours stay the same for everybody.

**What lasts more than a day is one instance**, from its first day to its last. Eid, Passover or Lunar New Year have a
`start` and an `end` like any event of several days. Long times that other days lie in have `background` set as well:

| Religion | With `background` |
| --- | --- |
| Islam | Ramadan |
| Christianity | Lent and Advent; for Orthodox countries, Great Lent and the Nativity Fast |
| Hinduism | Navratri, Chaitra Navratri, the Ganesh festival and the Diwali festival |
| Buddhism | Vassa, in Thailand, Laos, Cambodia and Myanmar |

Draw those behind the days, as a light band in their colour, and not as one more event. `GetInstances` gives them for
every window that they touch, once, with the real `start`, even when that is weeks before the window.

They have `read_only` set and no `revision`. They can be hidden with `UpdateCalendar(id, {hidden: true})`. Any other change
fails with `Invalid`.

**Which country.** The one the person chose in the settings; else what the location service (GeoClue) says, looked up on
this computer; else the country of the time zone. The first country also decides which religions are shown, until the
person chooses; travelling does not change that.

**How sure they are.** Islamic days are worked out from the Umm al-Qura calendar, and one day later in countries that wait
to see the moon themselves, such as Pakistan. The notes of a day say so when it can still move. The person can correct it
by up to two days. Public holidays are known from 2020 to 2040, for the whole country and not for single provinces.

## Connected accounts

The person can connect Google and Outlook accounts in the settings. Their calendars are then in `ListCalendars` like any
other, with the address in `account`, such as `sara@gmail.com`, and their events are in every answer: `GetInstances`,
`GetNext`, `GetDays`, `Search` and `FreeBusy`. Reminders work as well. There is nothing that your app has to do for them.

They are copies, so they have `read_only` set. `UpdateCalendar` can change `hidden` and `color` of such a calendar. Any
other change to it or its events fails with `Invalid`, because it has to be made in the account. Changes that come from an
account send `Changed`, but are not in `ListChanges` and cannot be undone. To tell copies from holidays, look at `account`:
it is empty for holidays.

An event keeps its `id` for as long as the account is connected. `link` is the page of the online meeting, or that of the
event at Google or Microsoft. A repeating event from Outlook has `repeats` set and an empty `repeat`, because its days are
fetched one by one: from a year ago to two years ahead.

## Fields

**An event you send** (`CreateEvent`, `UpdateEvent`, `Compose`). All are optional, except `start` for a new one. A field
with a wrong name is refused, not ignored.

| Field | Type | |
| --- | --- | --- |
| `title`, `place`, `notes`, `link` | `s` | Plain text |
| `start`, `end` | `s` | See above. Without an end: an hour, or the whole day |
| `repeat` | `s` | An iCalendar rule, `FREQ=WEEKLY;BYDAY=MO,WE`. Empty stops it |
| `reminders` | `ai` | Minutes before the start. Left out, a new event gets those of its calendar |
| `status` | `s` | `confirmed`, `tentative` or `cancelled` |
| `busy` | `b` | Whether it blocks the time |
| `private` | `b` | |
| `tags` | `as` | |
| `color` | `s` | `#rrggbb`; empty for the calendar's own |
| `calendar` | `s` | Moves the whole event there |

**An event you get** from `GetEvent` has these too, and `id`, `occurrence`, `revision` (`t`), `uid`, `all_day`, `changed`
(this day differs from the others), `other_reminders` (`u`, reminders of kinds that only files can hold), `read_only`
and `background`.

**An instance** has `id`, `occurrence`, `calendar`, `revision`, `title`, `place`, `color`, `start`, `end`, `starts_at` and
`ends_at` (`x`), `all_day`, `repeats`, `reminds`, `status`, `busy`, `read_only` and `background`.

**A calendar** has `id`, `name`, `color`, `hidden`, `default`, `reminders` and `day_reminders` (`ai`, for new whole-day
events, in minutes before midnight), `read_only` and `account`. You can send all of these but `id`, `read_only` and
`account`.

## Signals

- `Changed(as calendars, t revision)`: something changed, holidays and the country included; ask again for what you show.
- `ReminderFired(s id, s occurrence)` and `ReminderDismissed(s id, s occurrence)`: sent only to programs that may read and
  have called the service before.

## Errors

All begin with `os.zohara.Calendar1.Error.`: `AccessDenied`, `Conflict`, `NotFound`, `Invalid`, `Failed`. The message is in
plain words that can be shown to the person.

## Reminders

The service shows reminders itself, with no app open. Do not add your own for the same event.

## Manager

The interface `os.zohara.Calendar1.Manager`, on the same object. It answers only to the calendar's own programs: those in
the service's folder whose name begins with `zohara-calendar`. Everybody else gets `AccessDenied`.

| Method | What it does |
| --- | --- |
| `ListApps() → aa{sv}` | Programs that asked: `app`, `name`, `allowed` and `denied` (`as`) |
| `SetAccess(s app, as levels)` | Allows exactly these and refuses the rest |
| `ForgetApp(s app)` | The program has to ask again |
| `Settings() → a{sv}` | The settings below |
| `ChangeSettings(a{sv})` | Changes only those given |
| `Region() → a{sv}` | `country` (`PK`), its `name`, `found_by` (`choice`, `location`, `zone` or empty) and `moon` (`i`), the days that Hijri months begin later here |
| `ListCountries() → a(ss)` | Codes and names |
| `ListReligions() → aa{sv}` | `id`, `name`, `color` and `shown` |

| Setting | Type | |
| --- | --- | --- |
| `sound` | `b` | Reminders play a sound |
| `hide_details` | `b` | Reminders say only when |
| `holidays` | `b` | Show public holidays |
| `country` | `s` | Such as `PK`; empty finds it out |
| `use_location` | `b` | Whether the location service may be asked |
| `religions` | `as` | Whose days are shown |
| `moon` | `s` | `-2` to `2` days later than calculated; empty is what is usual in the country |

### Accounts

Another program, `zohara-calendar-sync`, signs in and fetches, so that the one that keeps the events needs no network. It is
`os.zohara.CalendarSync1` at `/os/zohara/CalendarSync1`, starts by itself, and also answers only to the calendar's own
programs.

| Method | What it does |
| --- | --- |
| `ListProviders() → as` | Which of `google` and `microsoft` this build can connect to |
| `ListAccounts() → aa{sv}` | `id`, `provider`, `name` (the address), `state`, `problem` (words for the person) and `fetched` (`x`, seconds since 1970) |
| `Connect(s provider) → s` | Begins a sign-in and gives the page to open in the browser. It waits 15 minutes |
| `Cancel()` | Stops waiting |
| `Disconnect(s id)` | Forgets the sign-in and removes the copies |
| `Refresh() → us` | Fetches now, and answers when it is done: `0`, and what went wrong, or nothing. More than three times in a minute, or while Google or Microsoft is busy, it fetches nothing and answers after how many seconds it can again, and words for the person |

A `state` is `new`, `ok`, `offline` or `busy` (it tries again by itself), `sign-in` (the person has to connect it again), `keyring`
(locked or missing) or `failed`. The signal `SignInEnded(s account, s problem)` says how a sign-in went; both are empty when
it was cancelled. `AccountsChanged()` says to ask again.

By itself it looks for changes two or three times a minute in the calendars that are shown, and every 15 minutes in all.

It hands over what it has fetched with these methods of `os.zohara.Calendar1.Manager`:

| Method | What it does |
| --- | --- |
| `PutAccount(s account, s name, aa{sv} calendars)` | The calendars of an account: `remote` (its own id), `name`, `color`, `hidden` (`b`, when it is new here). Others of the account are removed |
| `HiddenOfAccount(s account) → as` | Its calendars that are not shown, by `remote` |
| `PutAccountEvents(s account, s remote, ay file) → u` | Makes a copy the same as this `.ics` file, and says how many events were different |
| `RemoveAccount(s account)` | Removes the copies |

## The app

The window is a normal desktop app: `os.zohara.Calendar`, at `/os/zohara/Calendar`, with the interface
`org.freedesktop.Application`. D-Bus starts it when it is not running.

| Call | What it does |
| --- | --- |
| `Activate(a{sv})` | Brings the window up, or starts it |
| `Open(as uris, a{sv})` | Offers to import `.ics` files |
| `ActivateAction("show", [s date], a{sv})` | As `Show` |
| `ActivateAction("open", [(ss) event], a{sv})` | As `OpenEvent` |
| `ActivateAction("compose", [a{sv} event], a{sv})` | As `Compose`, without the check for mistakes |

## The command

`zohara-calendar --help` lists what it does: `add`, `list`, `search`, `show`, `delete`, `undo`, `history`, `deleted`,
`calendars`, `accounts`, `holidays`, `import`, `export`, `access` and `reminders`. For example:

```sh
zohara-calendar add "Dentist" --at "tomorrow 16:00" --remind 1h
zohara-calendar holidays --country PK --religions islam
```

## Rust

The crate `zohara-calendar-client` in this repository has a type for everything here. It needs `zbus` 5.

```rust
use zohara_calendar_client::{Calendar1Proxy, Changes};

let bus = zbus::Connection::session().await?;
let calendar = Calendar1Proxy::new(&bus).await?;
calendar.request_access("add").await?;
let dentist = Changes {
    title: Some("Dentist".into()),
    start: Some("2027-01-05T16:00:00[Asia/Karachi]".into()),
    ..Changes::default()
};
let (id, revision) = calendar.create_event("", &dentist).await?;
```

## For the compositor and the shell

What a desktop needs, and the call for it:

| In the desktop | Call |
| --- | --- |
| Dots under the days of the clock's month | `GetDays(first, last)` |
| A band behind Ramadan and the like | `GetInstances` for the month, those with `background` |
| The list for the day that was clicked | `GetInstances(start, end, [])` |
| "Next: Dentist at 16:00", on the panel or the lock screen | `GetNext(5)`, and skip those with `all_day`, which holidays always have |
| A click on an event | `OpenEvent(id, occurrence)` |
| "Open calendar", or a double click on a day | `Show(date)` |
| A quick "New event" | `Compose({start: …})` |
| Do not disturb during a meeting | `FreeBusy(now, now + 60)` |
| Keep all of it fresh | The signal `Changed` |
| Start the app, or bring its window up | `Activate` on `os.zohara.Calendar` |

- **The window's app id** on Wayland (`xdg_toplevel.set_app_id`) is `os.zohara.Calendar`, the same as its desktop file.
  Use it for window rules, the taskbar and the start menu's icon.
- **Window buttons.** The app draws its own minimize, maximize and close. It sends `set_minimized`, `set_maximized` and
  `unset_maximized`, so the compositor has to handle those three.
- **Reminders** arrive as ordinary notifications, over `org.freedesktop.Notifications`, with the buttons `default`,
  `snooze-5`, `snooze-60`, `tomorrow` and `done`. A notification server only has to send `ActionInvoked` with the key,
  and `NotificationClosed` with reason 2 when the person closes it. Critical urgency means that it should stay.
- **The lock screen** should show `GetNext` only if the person wants that: titles are private.
- **Permission.** Installed as `/usr/bin/zohara-shell`, the shell can read from the start. A build that runs from a
  `target` folder is a stranger and asks once: call `RequestAccess("read")` when it starts.
- **Never call it on the thread that draws.** Answers take a few milliseconds, but the first call may have to start the
  service. A compositor calls from another thread, a GTK shell without waiting.
- **When it is not installed**, calls fail with `org.freedesktop.DBus.Error.ServiceUnknown`. Show the plain month then.

In the compositor, with the blocking half of `zbus` on a thread of its own:

```rust
use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;

fn next_events(bus: &Connection) -> zbus::Result<Vec<HashMap<String, OwnedValue>>> {
    let calendar = Proxy::new(bus, "os.zohara.Calendar1", "/os/zohara/Calendar1", "os.zohara.Calendar1")?;
    calendar.call("GetNext", &(5u32,))
}

fn watch(bus: &Connection, changed: impl Fn()) -> zbus::Result<()> {
    let calendar = Proxy::new(bus, "os.zohara.Calendar1", "/os/zohara/Calendar1", "os.zohara.Calendar1")?;
    for _ in calendar.receive_signal("Changed")? {
        changed();
    }
    Ok(())
}
```

In the shell, with GTK and no other library:

```rust
use gtk4::{gio, glib, prelude::*};

/// Marks the days of a month that have something on them.
fn mark(calendar: &gtk4::Calendar, first: &str, last: &str) {
    let calendar = calendar.clone();
    let days = (first, last).to_variant();
    let kind = glib::VariantTy::new("(a(suas))").unwrap();
    glib::spawn_future_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else { return };
        let name = "os.zohara.Calendar1";
        let call = bus.call_future(
            Some(name), "/os/zohara/Calendar1", name, "GetDays",
            Some(&days), Some(kind), gio::DBusCallFlags::NONE, 5_000,
        );
        let Ok(answer) = call.await else { return };
        calendar.clear_marks();
        for (date, _count, _colors) in answer.child_value(0).get::<Vec<(String, u32, Vec<String>)>>().unwrap_or_default() {
            if let Some(day) = date.rsplit('-').next().and_then(|day| day.parse().ok()) {
                calendar.mark_day(day);
            }
        }
    });
}
```

To try any of it without writing code:

```sh
busctl --user call os.zohara.Calendar1 /os/zohara/Calendar1 os.zohara.Calendar1 GetDays ss 2026-12-01 2026-12-31
busctl --user call os.zohara.Calendar1 /os/zohara/Calendar1 os.zohara.Calendar1 Show s 2026-12-25
busctl --user monitor os.zohara.Calendar1
```

## Where things are

- `~/.local/share/zohara/calendar/calendar.db`: the events. Do not write to it; the service has it open.
- `~/.local/share/zohara/calendar/backups/`: a copy of every calendar as `.ics`, one folder a day, 14 kept.
- `~/.local/share/zohara/calendar/accounts.json`: which accounts are connected. Their sign-ins are in the keyring.
- `~/.cache/zohara/calendar/`: what was last fetched from Google, and where to go on from at Microsoft, so that
  only changes have to be fetched. The daily
  copies leave out events from accounts, because those can be fetched again.
