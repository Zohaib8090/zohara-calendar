# The calendar API

Every app on Zohara OS can use the calendar: read it, add to it, or open it. Zohara's own calendar app uses exactly this
API and nothing else.

It runs over D-Bus on the session bus. Name and interface are `os.zohara.Calendar1`, the object is
`/os/zohara/Calendar1`. The service starts by itself when it is first called. The `1` is the version: a change that would
break apps becomes `os.zohara.Calendar2`, and this one stays.

## A first event

Any language that can speak D-Bus will do. From a terminal:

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

In Rust, with the crate `zohara-calendar-client` from this repository, see the example at the top of
[`crates/client/src/lib.rs`](../crates/client/src/lib.rs).

For scripts there is also the command `zohara-calendar`; `zohara-calendar --help` lists what it does.

## Permission

| Level  | The app can                                                        |
| ------ | ------------------------------------------------------------------ |
| (none) | Open the calendar, or a filled-in form that the person saves       |
| `add`  | Add events, without seeing any                                     |
| `busy` | See when the person is busy, not why                               |
| `read` | See everything                                                     |
| `full` | See, add, change and delete everything                             |

Call `RequestAccess(level)` first. The person is asked once, in a pop-up, and the answer is remembered. The call returns
when they have answered, so give it more than two minutes before timing out. Ask for the smallest level that does the job.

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

| Method | Needs | What it does |
| --- | --- | --- |
| `Show(s date)` | | Opens the calendar on a day; empty is today |
| `Compose(a{sv} event)` | | Opens a filled-in form |
| `RequestAccess(s level)` | | Asks the person |
| `Access() → as` | | The levels this app has |
| `ListCalendars() → aa{sv}` | read | Calendars |
| `GetInstances(x start, x end, as calendars) → aa{sv}, b` | read | What happens in a window, repeats worked out. No calendars means all that are not hidden. The second value is false if there was too much to show |
| `GetEvent(s id, s occurrence) → a{sv}` | read | Everything about an event, on one of its days. An empty occurrence means the first |
| `Search(s text, u limit) → aa{sv}` | read | Events with all the words in title, place or notes, the next ones first |
| `FreeBusy(x start, x end) → a(xx)` | busy | Times that are taken |
| `CreateEvent(s calendar, a{sv} event) → s id, t revision` | add | An empty calendar means the default one |
| `UpdateEvent(s id, s occurrence, s scope, t revision, a{sv} changes) → s id, t revision` | full | Changes only the fields given |
| `DeleteEvent(s id, s occurrence, s scope, t revision) → t` | full | |
| `CreateCalendar(a{sv}) → s id, t` | full | |
| `UpdateCalendar(s id, a{sv}) → t` | full | |
| `DeleteCalendar(s id) → t` | full | With its events. The last calendar cannot be deleted |
| `PreviewIcs(ay file) → a{sv}` | read | What importing a file would do |
| `ImportIcs(s calendar, ay file) → a{sv}` | full | Adds new events, updates older versions, skips the rest |
| `ExportIcs(s calendar) → ay` | read | |
| `Undo(t revision) → t` | full | Takes back a change. Undoing an undo is redo |
| `ListChanges(u limit) → aa{sv}` | read | The last changes, newest first |
| `ListDeleted() → aa{sv}` | read | Events that `Undo` can bring back |
| `SnoozeReminder(s id, s occurrence, u minutes)` | full | |
| `DismissReminder(s id, s occurrence)` | full | |

### Repeating events

`occurrence` names one day of a repeating event. Take it from `GetInstances`; it stays the same when that day is moved.
`scope` says how far a change goes: `this` day, this and the `following` ones, or `all`. The `start` and `end` you give are
those of the occurrence you name, and the others move by as much. `following` splits the series in two, so it can answer
with a new id. For events that do not repeat, leave `occurrence` empty and use `all`.

### Two apps at once

Every event has a `revision`. Send back the one you read. If something else changed the event since, the call fails with
`Conflict` and nothing is overwritten: read it again and decide. Send `0` to skip the check.

Every change answers with a new revision. Keep it: `Undo(revision)` takes exactly that change back, for 30 days, as long as
nothing was built on top of it.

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
(this day differs from the others) and `other_reminders` (`u`, reminders of kinds that only files can hold).

**An instance** has `id`, `occurrence`, `calendar`, `revision`, `title`, `place`, `color`, `start`, `end`, `starts_at` and
`ends_at` (`x`), `all_day`, `repeats`, `reminds`, `status` and `busy`.

**A calendar** has `id`, `name`, `color`, `hidden`, `default`, `reminders` and `day_reminders` (`ai`, for new whole-day
events, in minutes before midnight).

## Signals

- `Changed(as calendars, t revision)`: something changed; ask again for what you show.
- `ReminderFired(s id, s occurrence)` and `ReminderDismissed(s id, s occurrence)`: only sent to apps that may read.

## Errors

All begin with `os.zohara.Calendar1.Error.`: `AccessDenied`, `Conflict`, `NotFound`, `Invalid`, `Failed`. The message is in
plain words that can be shown to the person.

## Reminders

The service shows reminders itself, with no app open. Do not add your own for the same event.

## Where things are

- `~/.local/share/zohara/calendar/calendar.db`: the events. Do not write to it; the service has it open.
- `~/.local/share/zohara/calendar/backups/`: a copy of every calendar as `.ics`, one folder a day, 14 kept.
