//! Working out which reminders are due, and sleeping until the next one.

use std::io;
use std::os::fd::OwnedFd;

use jiff::civil::Time;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use rustix::time::{Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec};
use tokio::io::unix::AsyncFd;
use zohara_calendar_core::{Occurrence, When, Window, calendar};
use zohara_calendar_store::{Error, Snooze, Store};

use crate::state::name_of;

/// How long after its moment a reminder is still worth a pop-up of its own,
/// even if its event is over.
const FRESH: SignedDuration = SignedDuration::from_mins(10);
/// More than this at once would bury the screen.
const MOST_POPUPS: usize = 6;
const UNTIL: &str = "reminded_until";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reminding {
    pub event: String,
    pub occurrence: String,
    pub title: String,
    pub place: String,
    pub start: When,
    pub ends_at: Timestamp,
}

/// What the person should hear about now.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub popups: Vec<Reminding>,
    /// Went off while nobody was there, for events that are over.
    pub missed: Vec<Reminding>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.popups.is_empty() && self.missed.is_empty()
    }
}

/// Everything that went off since the last time this was asked. The caller
/// confirms with [`done`] once the person has been told.
pub fn due(store: &mut Store, now: Timestamp, viewer: &TimeZone) -> Result<Batch, Error> {
    let until = store.meta(UNTIL)?.and_then(|text| Timestamp::from_second(text.parse().ok()?).ok());
    let Some(until) = until else {
        // The first start: nothing from before was missed.
        done(store, now)?;
        return Ok(Batch::default());
    };
    let mut batch = Batch::default();
    if until < now {
        // From the second after the last look, up to and including now.
        let second = SignedDuration::from_secs(1);
        let window = Window::new(until + second, now + second, viewer.clone());
        let entries = store.reminding(window.from(), window.to())?;
        for (at, due) in calendar::reminders_of(entries.iter().map(|e| &*e.series), &window, 1000) {
            let reminding = describe(&entries[at].id, &due.occurrence);
            let is_known = |r: &Reminding| r.event == reminding.event && r.occurrence == reminding.occurrence;
            if batch.popups.iter().chain(&batch.missed).any(is_known) {
                continue;
            }
            let fresh = due.at >= now - FRESH || due.occurrence.ends_at > now;
            if fresh { batch.popups.push(reminding) } else { batch.missed.push(reminding) }
        }
    }
    for snooze in store.snoozed()?.into_iter().take_while(|snooze| snooze.until <= now) {
        if let Some(reminding) = find(store, &snooze.event, &snooze.occurrence, viewer)
            && !batch.popups.iter().any(|r| r.event == snooze.event && r.occurrence == snooze.occurrence)
        {
            batch.popups.push(reminding);
        }
    }
    if batch.popups.len() > MOST_POPUPS {
        batch.missed.append(&mut batch.popups);
    }
    Ok(batch)
}

/// Remembers that the person has been told about everything up to `now`.
pub fn done(store: &Store, now: Timestamp) -> Result<(), Error> {
    for snooze in store.snoozed()?.into_iter().take_while(|snooze| snooze.until <= now) {
        store.end_snooze(&snooze.event, &snooze.occurrence)?;
    }
    store.set_meta(UNTIL, &now.as_second().to_string())
}

pub fn find(store: &mut Store, event: &str, occurrence: &str, viewer: &TimeZone) -> Option<Reminding> {
    let entry = store.entry(event).ok()?;
    let id = zohara_calendar_client::moment::read_occurrence(occurrence)?;
    entry.series.find_occurrence(&id, viewer).map(|o| describe(event, &o))
}

fn describe(event: &str, o: &Occurrence<'_>) -> Reminding {
    Reminding {
        event: event.to_owned(),
        occurrence: name_of(&o.id),
        title: o.event.title.clone(),
        place: o.event.location.clone(),
        start: o.start.clone(),
        ends_at: o.ends_at,
    }
}

/// When to look again: at the next reminder, or after a while in any case,
/// because the time zone can change without anybody saying so.
pub fn next(store: &mut Store, now: Timestamp, viewer: &TimeZone) -> Result<Timestamp, Error> {
    let latest = now + SignedDuration::from_mins(15);
    let window = Window::new(now + SignedDuration::from_secs(1), latest, viewer.clone());
    let entries = store.reminding(window.from(), window.to())?;
    let first = calendar::reminders_of(entries.iter().map(|e| &*e.series), &window, 1).first().map(|(_, due)| due.at);
    let snoozed = store.snoozed()?.first().map(|snooze| snooze.until);
    let next = [first, snoozed].into_iter().flatten().fold(latest, Timestamp::min);
    Ok(next.max(now + SignedDuration::from_secs(1)))
}

pub fn snooze(store: &Store, event: &str, occurrence: &str, until: Timestamp) -> Result<(), Error> {
    store.snooze(&Snooze { event: event.into(), occurrence: occurrence.into(), until })
}

/// Nine in the morning of the next day.
pub fn tomorrow(now: Timestamp, viewer: &TimeZone) -> Timestamp {
    let day = viewer.to_datetime(now).date().tomorrow().ok();
    let nine = day
        .and_then(|day| viewer.to_ambiguous_timestamp(day.to_datetime(Time::constant(9, 0, 0, 0))).compatible().ok());
    nine.unwrap_or(now + SignedDuration::from_hours(24))
}

/// "At 16:00, in 15 minutes, Clifton".
pub fn body(r: &Reminding, now: Timestamp, viewer: &TimeZone) -> String {
    let today = viewer.to_datetime(now).date();
    let starts_at = r.start.instant(viewer).unwrap_or(now);
    let wall = viewer.to_datetime(starts_at);
    let day = match today.duration_until(wall.date()).as_hours() / 24 {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        -1 => "Yesterday".to_owned(),
        _ => wall.strftime("%a %-d %b").to_string(),
    };
    let mut text = if r.start.is_date() { day } else { format!("{day} at {}", wall.strftime("%H:%M")) };
    let minutes = (starts_at.as_second() - now.as_second() + 30).div_euclid(60);
    if !r.start.is_date() && (1..=90).contains(&minutes) {
        text.push_str(&format!(", in {minutes} {}", if minutes == 1 { "minute" } else { "minutes" }));
    }
    if !r.place.trim().is_empty() {
        text.push_str(", ");
        text.push_str(r.place.trim());
    }
    text
}

/// A clock that keeps counting while the computer sleeps, so that what was due
/// in the meantime shows up on waking and not hours later.
pub struct Alarm {
    timer: AsyncFd<OwnedFd>,
}

impl Alarm {
    pub fn new() -> io::Result<Self> {
        let flags = TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC;
        let timer = rustix::time::timerfd_create(TimerfdClockId::Realtime, flags)?;
        // Deprecated because some types can swap the file behind it. An
        // `OwnedFd` cannot, and the replacement needs unsafe code.
        #[allow(deprecated)]
        Ok(Alarm { timer: AsyncFd::new(timer)? })
    }

    /// Waits until the clock shows `at`, or until somebody sets the clock.
    pub async fn wait(&self, at: Timestamp) -> io::Result<()> {
        let zero = Timespec { tv_sec: 0, tv_nsec: 0 };
        let value = Timespec { tv_sec: at.as_second().max(1), tv_nsec: 0 };
        let flags = TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET;
        rustix::time::timerfd_settime(self.timer.get_ref(), flags, &Itimerspec { it_interval: zero, it_value: value })?;
        loop {
            let mut ready = self.timer.readable().await?;
            let mut count = [0u8; 8];
            match ready.try_io(|timer| Ok(rustix::io::read(timer.get_ref(), &mut count)?)) {
                Ok(Ok(_)) => return Ok(()),
                // The clock was set. What is due has to be worked out again.
                Ok(Err(error)) if error.raw_os_error() == Some(rustix::io::Errno::CANCELED.raw_os_error()) => {
                    return Ok(());
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::State;
    use zohara_calendar_client::Changes;

    fn at(text: &str) -> Timestamp {
        format!("{text}:00+05:00").parse().unwrap()
    }

    fn karachi() -> TimeZone {
        TimeZone::get("Asia/Karachi").unwrap()
    }

    fn state(events: &[(&str, &str, &str)]) -> State {
        let mut state = State { store: Store::in_memory().unwrap() };
        for (title, start, repeat) in events {
            let start = if start.contains('T') { format!("{start}:00[Asia/Karachi]") } else { (*start).to_owned() };
            let event = Changes {
                title: Some((*title).into()),
                start: Some(start),
                repeat: Some((*repeat).into()),
                reminders: Some(vec![15]),
                ..Changes::default()
            };
            state.create_event("", "", &event).unwrap();
        }
        state
    }

    fn titles(list: &[Reminding]) -> Vec<&str> {
        list.iter().map(|r| r.title.as_str()).collect()
    }

    #[test]
    fn a_reminder_is_due_once() {
        let mut store = state(&[("Exam", "2027-01-05T09:00", "")]).store;
        let zone = karachi();
        // Nothing from before the first start counts as missed.
        assert!(due(&mut store, at("2027-01-05T08:00"), &zone).unwrap().is_empty());
        assert_eq!(next(&mut store, at("2027-01-05T08:00"), &zone).unwrap(), at("2027-01-05T08:15"));
        assert_eq!(next(&mut store, at("2027-01-05T08:40"), &zone).unwrap(), at("2027-01-05T08:45"));
        assert!(due(&mut store, at("2027-01-05T08:44"), &zone).unwrap().is_empty());
        done(&store, at("2027-01-05T08:44")).unwrap();
        assert_eq!(titles(&due(&mut store, at("2027-01-05T08:45"), &zone).unwrap().popups), ["Exam"]);
        // Not told yet, so still due.
        assert_eq!(titles(&due(&mut store, at("2027-01-05T08:45"), &zone).unwrap().popups), ["Exam"]);
        done(&store, at("2027-01-05T08:45")).unwrap();
        assert!(due(&mut store, at("2027-01-05T08:46"), &zone).unwrap().is_empty());
    }

    #[test]
    fn after_a_long_sleep_only_what_still_matters_pops_up() {
        let mut store = state(&[
            ("Over", "2027-01-05T09:00", ""),
            ("Still on", "2027-01-05T12:30", ""),
            ("Soon", "2027-01-05T13:10", ""),
            ("Later", "2027-01-05T18:00", ""),
        ])
        .store;
        let zone = karachi();
        done(&store, at("2027-01-05T07:00")).unwrap();
        let batch = due(&mut store, at("2027-01-05T13:00"), &zone).unwrap();
        assert_eq!((titles(&batch.popups), titles(&batch.missed)), (vec!["Still on", "Soon"], vec!["Over"]));
    }

    #[test]
    fn a_month_away_does_not_bury_the_screen() {
        let mut store = state(&[("Daily", "2027-01-01T09:00", "FREQ=DAILY")]).store;
        done(&store, at("2027-01-01T00:00")).unwrap();
        let batch = due(&mut store, at("2027-01-31T20:00"), &karachi()).unwrap();
        assert_eq!((batch.popups.len(), batch.missed.len()), (0, 31));
    }

    #[test]
    fn snoozing() {
        let mut state = state(&[("Exam", "2027-01-05T09:00", "")]);
        let zone = karachi();
        let now = at("2027-01-05T08:45");
        done(&state.store, at("2027-01-05T08:00")).unwrap();
        let first = due(&mut state.store, now, &zone).unwrap().popups.remove(0);
        done(&state.store, now).unwrap();
        snooze(&state.store, &first.event, &first.occurrence, at("2027-01-05T08:50")).unwrap();
        assert_eq!(next(&mut state.store, now, &zone).unwrap(), at("2027-01-05T08:50"));
        assert!(due(&mut state.store, at("2027-01-05T08:49"), &zone).unwrap().is_empty());
        assert_eq!(due(&mut state.store, at("2027-01-05T08:50"), &zone).unwrap().popups, std::slice::from_ref(&first));
        // It is gone once it was shown, or when the event is.
        state.delete_event("", &first.event, "", "all", 0).unwrap();
        assert!(due(&mut state.store, at("2027-01-05T08:51"), &zone).unwrap().is_empty());
        assert_eq!(tomorrow(now, &zone), at("2027-01-06T09:00"));
    }

    #[test]
    fn words_of_a_reminder() {
        let mut store = state(&[("Exam", "2027-01-05T09:00", ""), ("Trip", "2027-01-06", "")]).store;
        let zone = karachi();
        done(&store, at("2027-01-05T08:00")).unwrap();
        let now = at("2027-01-05T23:45");
        let batch = due(&mut store, now, &zone).unwrap();
        assert_eq!(body(&batch.popups[0], now, &zone), "Tomorrow");
        assert_eq!(body(&batch.missed[0], at("2027-01-05T08:45"), &zone), "Today at 09:00, in 15 minutes");
        assert_eq!(body(&batch.missed[0], at("2027-01-08T08:45"), &zone), "Tue 5 Jan at 09:00");
    }

    #[tokio::test]
    async fn the_alarm_rings() {
        let alarm = Alarm::new().unwrap();
        alarm.wait(Timestamp::now() - SignedDuration::from_secs(5)).await.unwrap();
        let start = std::time::Instant::now();
        alarm.wait(Timestamp::now() + SignedDuration::from_secs(1)).await.unwrap();
        assert!(start.elapsed().as_millis() <= 1100);
    }
}
