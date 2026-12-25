//! The full form of an event.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use jiff::ToSpan;
use jiff::civil::{Date, DateTime, Time};
use zohara_calendar_client::core::{When, Zone};
use zohara_calendar_client::{Changes, Event, moment};

use crate::peek::{self, Start};
use crate::window::Window;
use crate::words::{self, Pattern, Repeat, Until};
use crate::{chip, colors};

/// What the form starts with. `event` is the one being changed.
#[derive(Clone)]
pub struct Draft {
    event: Option<Event>,
    fields: Changes,
    all_day: bool,
    start: DateTime,
    end: DateTime,
    zone: Place,
}

/// Which clock the times are on.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    /// The clock of wherever the person is.
    Anywhere,
    Named(String),
}

impl Draft {
    pub fn new(w: &Rc<Window>, when: Start, title: String, calendar: String) -> Self {
        let zone = w.zone().iana_name().map_or(Place::Anywhere, |name| Place::Named(name.to_owned()));
        let fields =
            Changes { title: Some(title), calendar: (!calendar.is_empty()).then_some(calendar), ..Changes::default() };
        Draft { event: None, fields, all_day: when.all_day, start: when.start, end: when.end, zone }
    }

    pub fn edit(event: &Event) -> Self {
        let mut draft = Self::copy(event);
        draft.event = Some(event.clone());
        draft
    }

    /// Another event like this one, not yet saved.
    pub fn copy(event: &Event) -> Self {
        let read = |text: &str| moment::read(text);
        let zone = match read(&event.start).as_ref().and_then(When::zone) {
            Some(zone) => Place::Named(zone.name().to_owned()),
            None => Place::Anywhere,
        };
        let wall = |text: &str| read(text).map(|when| when.wall()).unwrap_or_default();
        let start = wall(&event.start);
        let end = match (read(&event.start), read(&event.end)) {
            // The end can be in another zone; the form shows one clock.
            (Some(When::Zoned(_, here)), Some(end)) => end.instant(here.rules()).map(|at| here.wall(at)),
            _ => None,
        };
        let fields = Changes {
            title: Some(event.title.clone()),
            place: Some(event.place.clone()),
            notes: Some(event.notes.clone()),
            link: Some(event.link.clone()),
            repeat: Some(event.repeat.clone()),
            reminders: Some(event.reminders.clone()),
            status: Some(event.status.clone()),
            busy: Some(event.busy),
            private: Some(event.private),
            // A copy of a holiday is an ordinary event.
            calendar: Some(if event.read_only { String::new() } else { event.calendar.clone() }),
            tags: Some(event.tags.clone()),
            color: None,
            start: None,
            end: None,
        };
        let end = end.unwrap_or_else(|| wall(&event.end));
        Draft { event: None, fields, all_day: event.all_day, start, end, zone }
    }

    /// A form that another app filled in.
    pub fn filled(w: &Rc<Window>, fields: Changes) -> Self {
        let read = |text: &Option<String>| text.as_deref().and_then(moment::read);
        let (start, end) = (read(&fields.start), read(&fields.end));
        let mut draft = Self::new(w, Start::days(w, w.date.get(), w.date.get(), false), String::new(), String::new());
        if let Some(start) = start {
            draft.all_day = start.is_date();
            draft.start = start.wall();
            draft.zone = start.zone().map_or(Place::Anywhere, |zone| Place::Named(zone.name().to_owned()));
            let usual = if draft.all_day { 1.day() } else { 1.hour() };
            let end = end.map(|end| end.wall()).filter(|end| *end >= draft.start);
            draft.end = end.or(draft.start.checked_add(usual).ok()).unwrap_or(draft.start);
        }
        draft.fields = fields;
        draft
    }
}

/// "Asia/Karachi" as "Karachi".
pub fn zone_name(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).replace('_', " ")
}

type Changed = Box<dyn Fn(Date)>;

/// A button with a date on it, which opens a small calendar.
#[derive(Clone)]
struct DateButton {
    button: gtk::MenuButton,
    date: Rc<Cell<Date>>,
    changed: Rc<RefCell<Vec<Changed>>>,
}

impl DateButton {
    fn new(date: Date, name: &str) -> Self {
        let calendar = gtk::Calendar::new();
        let popover = gtk::Popover::builder().child(&calendar).build();
        let button = gtk::MenuButton::builder().popover(&popover).valign(gtk::Align::Center).build();
        button.set_tooltip_text(Some(name));
        let this = DateButton { button, date: Rc::new(Cell::new(date)), changed: Rc::default() };
        this.write();
        popover.connect_show(glib::clone!(
            #[strong(rename_to = date)]
            this.date,
            #[weak]
            calendar,
            move |_| {
                let day = date.get();
                let at = (i32::from(day.year()), i32::from(day.month()), i32::from(day.day()));
                if let Ok(day) = glib::DateTime::from_utc(at.0, at.1, at.2, 0, 0, 0.0) {
                    calendar.select_day(&day);
                }
            }
        ));
        calendar.connect_day_selected(glib::clone!(
            #[strong]
            this,
            move |calendar| {
                let day = calendar.date();
                let new = Date::new(day.year() as i16, day.month() as i8, day.day_of_month() as i8);
                if let Some(new) = new.ok().filter(|new| *new != this.date.get()) {
                    this.set(new);
                    this.changed.borrow().iter().for_each(|changed| changed(new));
                }
            }
        ));
        this
    }

    fn write(&self) {
        self.button.set_label(&words::date(self.date.get()));
    }

    fn set(&self, date: Date) {
        self.date.set(date);
        self.write();
    }

    fn connect(&self, changed: impl Fn(Date) + 'static) {
        self.changed.borrow_mut().push(Box::new(changed));
    }
}

fn combo(title: &str, choices: &[&str], now: usize) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(choices)).build();
    row.set_selected(now as u32);
    row
}

fn group(rows: &[&gtk::Widget]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    for row in rows {
        group.add(*row);
    }
    group
}

/// The rows about repeating, which come and go with the choice.
struct RepeatRows {
    choice: adw::ComboRow,
    choices: RefCell<Vec<Option<Pattern>>>,
    every: adw::SpinRow,
    weekdays: adw::ActionRow,
    toggles: Vec<gtk::ToggleButton>,
    ends: adw::ComboRow,
    until: DateButton,
    until_row: adw::ActionRow,
    times: adw::SpinRow,
    /// A rule from elsewhere that these rows cannot show. It is kept.
    foreign: Option<String>,
    start: Cell<Date>,
}

const UNITS: [&str; 5] = ["day", "week", "month", "month", "year"];

impl RepeatRows {
    fn new(rule: &str, start: Date) -> Rc<Self> {
        let known = Repeat::read(rule, start);
        let foreign = (!rule.is_empty() && known.is_none()).then(|| rule.to_owned());
        let repeat = known.clone().unwrap_or(Repeat { pattern: Pattern::Daily, every: 1, until: Until::Forever });
        let choice = combo("Repeats", &[], 0);
        let every = adw::SpinRow::with_range(1.0, 99.0, 1.0);
        every.set_title("Every");
        every.set_value(f64::from(repeat.every));
        let weekdays = adw::ActionRow::builder().title("On").build();
        let days = gtk::Box::builder().spacing(4).valign(gtk::Align::Center).build();
        let chosen = match &repeat.pattern {
            Pattern::Weekly(days) => days.clone(),
            _ => vec![start.weekday()],
        };
        let toggles: Vec<_> = words::DAYS
            .iter()
            .map(|day| {
                let name = words::weekday(*day);
                let toggle = gtk::ToggleButton::builder().label(&name[..2]).tooltip_text(name).build();
                toggle.set_active(chosen.contains(day));
                toggle.update_property(&[gtk::accessible::Property::Label(name)]);
                toggle.add_css_class("weekday");
                days.append(&toggle);
                toggle
            })
            .collect();
        weekdays.add_suffix(&days);
        let (kind, last, times) = match &repeat.until {
            Until::Forever => (0, None, 10),
            Until::Day(date) => (1, Some(*date), 10),
            Until::Times(times) => (2, None, *times),
        };
        let ends = combo("Stops", &["Never", "On a date", "After a number of times"], kind);
        let usual = start.checked_add(1.month()).unwrap_or(start);
        let until = DateButton::new(last.unwrap_or(usual), "Last day");
        let until_row = adw::ActionRow::builder().title("Last day").build();
        until_row.add_suffix(&until.button);
        let count = adw::SpinRow::with_range(1.0, 999.0, 1.0);
        count.set_title("Times");
        count.set_value(f64::from(times));

        let rows = Rc::new(RepeatRows {
            choice,
            choices: RefCell::default(),
            every,
            weekdays,
            toggles,
            ends,
            until,
            until_row,
            times: count,
            foreign,
            start: Cell::new(start),
        });
        rows.offer(known.as_ref().map(|repeat| repeat.pattern.clone()), start);
        for row in [&rows.choice, &rows.ends] {
            let weak = Rc::downgrade(&rows);
            row.connect_selected_notify(move |_| {
                if let Some(rows) = weak.upgrade() {
                    rows.arrange();
                }
            });
        }
        let weak = Rc::downgrade(&rows);
        rows.every.connect_value_notify(move |_| {
            if let Some(rows) = weak.upgrade() {
                rows.arrange();
            }
        });
        rows.arrange();
        rows
    }

    /// The choices for an event that starts on `start`.
    fn offer(&self, chosen: Option<Pattern>, start: Date) {
        self.start.set(start);
        let nth = words::position(start);
        let mut choices =
            vec![None, Some(Pattern::Daily), Some(Pattern::Weekly(Vec::new())), Some(Pattern::MonthlyOnDay)];
        if nth <= 4 {
            choices.push(Some(Pattern::MonthlyOnNth(nth)));
        }
        if words::is_last(start) {
            choices.push(Some(Pattern::MonthlyOnNth(-1)));
        }
        choices.push(Some(Pattern::Yearly));
        let mut names: Vec<String> = choices
            .iter()
            .map(|choice| match choice {
                None => "Never".to_owned(),
                Some(Pattern::Weekly(_)) => "Every week".to_owned(),
                Some(pattern) => Repeat { pattern: pattern.clone(), every: 1, until: Until::Forever }.words(start),
            })
            .collect();
        if self.foreign.is_some() {
            choices.push(None);
            names.push("By its own rule".to_owned());
        }
        let kind = |pattern: &Pattern| match pattern {
            Pattern::Weekly(_) => Pattern::Weekly(Vec::new()),
            other => other.clone(),
        };
        let at = match (&chosen, &self.foreign) {
            (None, Some(_)) => choices.len() - 1,
            (None, None) => 0,
            (Some(chosen), _) => {
                let same = choices.iter().position(|choice| *choice == Some(kind(chosen)));
                same.unwrap_or(match chosen {
                    // Another date can be another Friday of the month.
                    Pattern::MonthlyOnNth(_) => 4,
                    _ => 0,
                })
            }
        };
        *self.choices.borrow_mut() = choices;
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        self.choice.set_model(Some(&gtk::StringList::new(&names)));
        self.choice.set_selected(at as u32);
    }

    fn pattern(&self) -> Option<Pattern> {
        self.choices.borrow().get(self.choice.selected() as usize).cloned().flatten()
    }

    fn is_foreign(&self) -> bool {
        self.foreign.is_some() && self.choice.selected() as usize == self.choices.borrow().len() - 1
    }

    fn moved(&self, start: Date) {
        let old = self.start.get();
        let day = |date: Date| &self.toggles[date.weekday().to_monday_zero_offset() as usize];
        // An event every Friday that moves to Saturday is every Saturday.
        if self.toggles.iter().filter(|t| t.is_active()).count() == 1 && day(old).is_active() {
            day(old).set_active(false);
            day(start).set_active(true);
        }
        self.offer(self.pattern(), start);
    }

    fn arrange(&self) {
        let pattern = self.pattern();
        let on = pattern.is_some();
        self.every.set_visible(on);
        self.weekdays.set_visible(matches!(pattern, Some(Pattern::Weekly(_))));
        self.ends.set_visible(on);
        self.until_row.set_visible(on && self.ends.selected() == 1);
        self.times.set_visible(on && self.ends.selected() == 2);
        let unit = match pattern {
            Some(Pattern::Daily) | None => 0,
            Some(Pattern::Weekly(_)) => 1,
            Some(Pattern::MonthlyOnDay) => 2,
            Some(Pattern::MonthlyOnNth(_)) => 3,
            Some(Pattern::Yearly) => 4,
        };
        self.every.set_subtitle(&words::count(self.every.value() as u32, UNITS[unit]));
    }

    fn write(&self) -> String {
        if self.is_foreign() {
            return self.foreign.clone().unwrap_or_default();
        }
        let start = self.start.get();
        let Some(mut pattern) = self.pattern() else { return String::new() };
        if let Pattern::Weekly(days) = &mut pattern {
            *days = words::DAYS.iter().zip(&self.toggles).filter(|(_, t)| t.is_active()).map(|(day, _)| *day).collect();
            if days.is_empty() {
                days.push(start.weekday());
            }
        }
        let until = match self.ends.selected() {
            1 => Until::Day(self.until.date.get().max(start)),
            2 => Until::Times(self.times.value() as u32),
            _ => Until::Forever,
        };
        Repeat { pattern, every: self.every.value() as u32, until }.write(start)
    }
}

/// The reminders, one to a row, with a menu to add more.
pub struct Reminders {
    pub group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
    pub minutes: RefCell<Vec<i32>>,
    all_day: Cell<bool>,
    twelve: bool,
    menu: gtk::MenuButton,
}

const TIMED: [i32; 9] = [0, 5, 10, 15, 30, 60, 120, 1440, 10_080];
const WHOLE: [i32; 6] = [-540, -480, 240, 360, 1440 + 360, 10_080 + 360 - 1440];

impl Reminders {
    pub fn new(title: &str, minutes: Vec<i32>, all_day: bool, twelve: bool) -> Rc<Self> {
        let menu = gtk::MenuButton::builder().label("Add").css_classes(["flat"]).build();
        let group = adw::PreferencesGroup::builder().title(title).header_suffix(&menu).build();
        let this = Rc::new(Reminders {
            group,
            rows: RefCell::default(),
            minutes: RefCell::new(minutes),
            all_day: Cell::new(all_day),
            twelve,
            menu,
        });
        this.fill();
        this
    }

    fn words(&self, minutes: i32) -> String {
        if self.all_day.get() { words::day_reminder(minutes, self.twelve) } else { words::reminder(minutes) }
    }

    pub fn change(self: &Rc<Self>, all_day: bool, minutes: Vec<i32>) {
        self.all_day.set(all_day);
        self.minutes.replace(minutes);
        self.fill();
    }

    fn fill(self: &Rc<Self>) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let mut minutes = self.minutes.borrow().clone();
        minutes.sort_unstable();
        minutes.dedup();
        for at in &minutes {
            let row = adw::ActionRow::builder().title(self.words(*at)).build();
            let remove = gtk::Button::builder().icon_name("window-close-symbolic").css_classes(["flat"]).build();
            remove.set_valign(gtk::Align::Center);
            remove.set_tooltip_text(Some("Remove this reminder"));
            let (this, at) = (Rc::downgrade(self), *at);
            remove.connect_clicked(move |_| {
                if let Some(this) = this.upgrade() {
                    this.minutes.borrow_mut().retain(|other| *other != at);
                    this.fill();
                }
            });
            row.add_suffix(&remove);
            self.group.add(&row);
            self.rows.borrow_mut().push(row);
        }
        if minutes.is_empty() {
            let row = adw::ActionRow::builder().title("No reminder").css_classes(["z-dim"]).build();
            self.group.add(&row);
            self.rows.borrow_mut().push(row);
        }
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let popover = gtk::Popover::builder().child(&list).build();
        for at in if self.all_day.get() { WHOLE.as_slice() } else { TIMED.as_slice() } {
            if minutes.contains(at) {
                continue;
            }
            let button =
                gtk::Button::builder().css_classes(["flat"]).child(&chip::label(&self.words(*at), "name")).build();
            let (this, at, popover) = (Rc::downgrade(self), *at, popover.downgrade());
            button.connect_clicked(move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                let this = this.clone();
                glib::idle_add_local_once(move || {
                    if let Some(this) = this.upgrade() {
                        this.minutes.borrow_mut().push(at);
                        this.fill();
                    }
                });
            });
            list.append(&button);
        }
        self.menu.set_popover(Some(&popover));
        self.minutes.replace(minutes);
    }
}

pub fn open(w: &Rc<Window>, draft: Draft) {
    let twelve = w.prefs.borrow().twelve_hours;
    let title = adw::EntryRow::builder().title("Title").text(draft.fields.title.as_deref().unwrap_or("")).build();
    title.set_activates_default(true);

    let whole = adw::SwitchRow::builder().title("All day").active(draft.all_day).build();
    // The form shows the last day; the event ends at the midnight after it.
    let last = if draft.all_day { draft.end.date().yesterday().unwrap_or(draft.end.date()) } else { draft.end.date() };
    let first = draft.start.date();
    let (from_day, to_day) = (DateButton::new(first, "First day"), DateButton::new(last.max(first), "Last day"));
    let usual = |time: Time, hour: i8| if draft.all_day { Time::constant(hour, 0, 0, 0) } else { time };
    let from = peek::time_box(usual(draft.start.time(), 9), twelve, "Start time");
    let to = peek::time_box(usual(draft.end.time(), 10), twelve, "End time");
    peek::keep_length(&from, &to, twelve);
    let when_row = |title: &str, date: &DateButton, time: &gtk::Entry| {
        let row = adw::ActionRow::builder().title(title).build();
        time.set_valign(gtk::Align::Center);
        row.add_suffix(&date.button);
        row.add_suffix(time);
        row
    };
    let (starts, ends) = (when_row("Starts", &from_day, &from), when_row("Ends", &to_day, &to));

    // Changing the first day takes the last one along.
    let gap = Rc::new(Cell::new(first.until(last.max(first)).map(|span| span.get_days()).unwrap_or(0)));
    from_day.connect(glib::clone!(
        #[strong]
        to_day,
        #[strong]
        gap,
        move |day| to_day.set(day.checked_add(gap.get().days()).unwrap_or(day))
    ));
    to_day.connect(glib::clone!(
        #[strong]
        from_day,
        #[strong]
        gap,
        #[strong]
        to_day,
        move |day| {
            let days = from_day.date.get().until(day).map(|span| span.get_days()).unwrap_or(0);
            if days < 0 {
                to_day.set(from_day.date.get());
            }
            gap.set(days.max(0));
        }
    ));

    let (zone, zones) = zone_row(w, &draft.zone);
    let start_day = draft.start.date();
    let repeat = RepeatRows::new(draft.fields.repeat.as_deref().unwrap_or(""), start_day);
    from_day.connect(glib::clone!(
        #[weak]
        repeat,
        move |day| repeat.moved(day)
    ));

    let calendars = w.own_calendars();
    let ids: Vec<String> = calendars.iter().map(|c| c.id.clone()).collect();
    let names: Vec<&str> = calendars.iter().map(|c| c.name.as_str()).collect();
    let wanted = draft.fields.calendar.clone().unwrap_or_default();
    let at = calendars.iter().position(|c| if wanted.is_empty() { c.default } else { c.id == wanted });
    let calendar = combo("Calendar", &names, at.unwrap_or(0));
    let usual_reminders = {
        let ids = ids.clone();
        let calendars = calendars.clone();
        move |calendar: u32, all_day: bool| {
            let found = ids.get(calendar as usize).and_then(|id| calendars.iter().find(|c| c.id == *id));
            found.map(|c| if all_day { c.day_reminders.clone() } else { c.reminders.clone() }).unwrap_or_default()
        }
    };
    let given = draft.fields.reminders.clone();
    let reminders = given.unwrap_or_else(|| usual_reminders(calendar.selected(), draft.all_day));
    let reminders = Reminders::new("Reminders", reminders, draft.all_day, twelve);

    let place = adw::EntryRow::builder().title("Place").text(draft.fields.place.as_deref().unwrap_or("")).build();
    let link = adw::EntryRow::builder().title("Link").text(draft.fields.link.as_deref().unwrap_or("")).build();
    link.set_input_purpose(gtk::InputPurpose::Url);
    let notes = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).css_classes(["notes"]).build();
    notes.set_accepts_tab(false);
    notes.set_height_request(88);
    notes.buffer().set_text(draft.fields.notes.as_deref().unwrap_or(""));
    notes.update_property(&[gtk::accessible::Property::Label("Notes")]);
    let notes_card = gtk::Box::builder().css_classes(["card", "z-card"]).overflow(gtk::Overflow::Hidden).build();
    notes.set_hexpand(true);
    notes_card.append(&notes);
    let notes_group = adw::PreferencesGroup::builder().title("Notes").build();
    notes_group.add(&notes_card);

    let color_now = draft.event.as_ref().map(|e| e.color.clone()).unwrap_or_default();
    let own = calendars.iter().find(|c| Some(&c.id) == draft.event.as_ref().map(|e| &e.calendar));
    let color_now =
        if own.is_some_and(|c| c.color.eq_ignore_ascii_case(&color_now)) { String::new() } else { color_now };
    let color: Rc<RefCell<Option<String>>> = Rc::default();
    let color_row = adw::ActionRow::builder().title("Colour").build();
    let chosen = color.clone();
    color_row.add_suffix(&colors::picker(&color_now, Some("Calendar’s"), move |new| {
        *chosen.borrow_mut() = Some(new.to_owned());
    }));
    let busy = combo("Show me as", &["Busy", "Free"], usize::from(draft.fields.busy == Some(false)));
    let states = ["confirmed", "tentative", "cancelled"];
    let state = states.iter().position(|s| Some(*s) == draft.fields.status.as_deref()).unwrap_or(0);
    let status = combo("Status", &["Certain", "Not certain yet", "Cancelled"], state);

    let page = adw::PreferencesPage::new();
    page.add(&group(&[title.upcast_ref()]));
    let when = group(&[whole.upcast_ref(), starts.upcast_ref(), ends.upcast_ref(), zone.upcast_ref()]);
    page.add(&when);
    page.add(&group(&[
        repeat.choice.upcast_ref(),
        repeat.every.upcast_ref(),
        repeat.weekdays.upcast_ref(),
        repeat.ends.upcast_ref(),
        repeat.until_row.upcast_ref(),
        repeat.times.upcast_ref(),
    ]));
    page.add(&group(&[place.upcast_ref(), link.upcast_ref()]));
    page.add(&reminders.group);
    page.add(&notes_group);
    page.add(&group(&[calendar.upcast_ref(), color_row.upcast_ref(), busy.upcast_ref(), status.upcast_ref()]));

    let arrange = glib::clone!(
        #[weak]
        from,
        #[weak]
        to,
        #[weak]
        zone,
        move |all_day: bool| {
            from.set_visible(!all_day);
            to.set_visible(!all_day);
            zone.set_visible(!all_day);
        }
    );
    arrange(draft.all_day);
    whole.connect_active_notify(glib::clone!(
        #[strong]
        reminders,
        #[weak]
        calendar,
        move |whole| {
            arrange(whole.is_active());
            // "15 minutes before" means nothing for a whole day.
            reminders.change(whole.is_active(), usual_reminders(calendar.selected(), whole.is_active()));
        }
    ));

    let head = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
    let name = if draft.event.is_some() { "Edit event" } else { "New event" };
    let (cancel, save) = (gtk::Button::with_label("Cancel"), gtk::Button::with_label("Save"));
    save.add_css_class("z-main");
    head.pack_start(&cancel);
    head.pack_end(&save);
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&head);
    let dialog = adw::Dialog::builder().title(name).child(&view).content_width(520).content_height(700).build();
    dialog.set_default_widget(Some(&save));
    dialog.set_focus(Some(&title));
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));

    let read = {
        let draft = draft.clone();
        let (whole, title, notes) = (whole.clone(), title.clone(), notes.clone());
        move || -> Result<Changes, String> {
            let all_day = whole.is_active();
            let time = |entry: &gtk::Entry| {
                words::read_time(&entry.text()).ok_or(format!("“{}” is not a time. Write 16:00 or 4pm.", entry.text()))
            };
            let (start, end) = if all_day {
                let after = to_day.date.get().tomorrow().map_err(|_| "That date is too far away.".to_owned())?;
                (When::Date(from_day.date.get()), When::Date(after))
            } else {
                let (a, b) = (from_day.date.get().to_datetime(time(&from)?), to_day.date.get().to_datetime(time(&to)?));
                // The same day with an earlier time is the night after it.
                let b = if b < a && b.date() == a.date() { b.checked_add(1.day()).unwrap_or(b) } else { b };
                match zones.get(zone.selected() as usize) {
                    Some(Place::Named(name)) => match Zone::named(name) {
                        Some(zone) => (When::Zoned(a, zone.clone()), When::Zoned(b, zone)),
                        // Only this event knows the zone, by its own name.
                        None => return Err(format!("The time zone “{name}” is not known here. Choose another.")),
                    },
                    _ => (When::Floating(a), When::Floating(b)),
                }
            };
            let buffer = notes.buffer();
            let mut fields = Changes {
                title: Some(title.text().trim().to_owned()),
                place: Some(place.text().trim().to_owned()),
                link: Some(link.text().trim().to_owned()),
                notes: Some(buffer.text(&buffer.start_iter(), &buffer.end_iter(), true).to_string()),
                start: Some(moment::write(&start)),
                end: Some(moment::write(&end)),
                repeat: Some(repeat.write()),
                reminders: Some(reminders.minutes.borrow().clone()),
                status: Some(states[status.selected().min(2) as usize].to_owned()),
                busy: Some(busy.selected() == 0),
                calendar: ids.get(calendar.selected() as usize).cloned(),
                color: color.borrow().clone(),
                tags: None,
                private: None,
            };
            if let Some(event) = &draft.event {
                only_changes(&mut fields, event, &draft);
            } else {
                (fields.tags, fields.private) = (draft.fields.tags.clone(), draft.fields.private);
                if fields.color.is_none() {
                    fields.color = draft.fields.color.clone();
                }
            }
            Ok(fields)
        }
    };
    let weak = Rc::downgrade(w);
    save.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |save| {
            let Some(w) = weak.upgrade() else { return };
            let fields = match read() {
                Ok(fields) => fields,
                Err(message) => {
                    w.tell(&message);
                    return;
                }
            };
            save.set_sensitive(false);
            let (event, save) = (draft.event.clone(), save.clone());
            glib::spawn_future_local(async move {
                let done = match event {
                    None => {
                        let calendar = fields.calendar.clone().unwrap_or_default();
                        w.create_now(calendar, Changes { calendar: None, ..fields }).await
                    }
                    Some(event) if fields == Changes::default() => {
                        drop(event);
                        true
                    }
                    Some(event) => w.update(&event, fields).await,
                };
                save.set_sensitive(true);
                // On a failure the words stay, so nothing has to be typed again.
                if done {
                    dialog.close();
                }
            });
        }
    ));
    dialog.present(Some(&w.window));
}

/// Leaves out what is as it was, so that one day of a repeating event keeps
/// following the others in everything that was not touched.
fn only_changes(fields: &mut Changes, event: &Event, draft: &Draft) {
    fn keep<T: PartialEq>(new: &mut Option<T>, old: &T) {
        if new.as_ref() == Some(old) {
            *new = None;
        }
    }
    keep(&mut fields.title, &event.title.trim().to_owned());
    keep(&mut fields.place, &event.place.trim().to_owned());
    keep(&mut fields.link, &event.link.trim().to_owned());
    keep(&mut fields.notes, &event.notes);
    let same_rule = fields.repeat.as_deref().is_some_and(|new| {
        let (new, old) = (Repeat::read(new, draft.start.date()), Repeat::read(&event.repeat, draft.start.date()));
        new.is_some() && new == old
    });
    if same_rule {
        fields.repeat = None;
    }
    keep(&mut fields.repeat, &event.repeat);
    let mut old = event.reminders.clone();
    old.sort_unstable();
    old.dedup();
    keep(&mut fields.reminders, &old);
    keep(&mut fields.status, &event.status);
    keep(&mut fields.busy, &event.busy);
    keep(&mut fields.calendar, &event.calendar);
    // The end can be in a zone of its own, so compare it as the form shows it.
    let (start, end) = (fields.start.as_deref().and_then(moment::read), fields.end.as_deref().and_then(moment::read));
    let same_zone = start.as_ref().is_some_and(|start| match (&draft.zone, start.zone()) {
        (Place::Named(name), Some(zone)) => zone.name() == name,
        (Place::Anywhere, None) => true,
        _ => false,
    });
    let whole = start.as_ref().is_some_and(When::is_date);
    let same = |when: &Option<When>, wall: DateTime| when.as_ref().is_some_and(|when| when.wall() == wall);
    if whole == event.all_day && (same_zone || whole) && same(&start, draft.start) && same(&end, draft.end) {
        (fields.start, fields.end) = (None, None);
    }
}

/// The zones, this one and the event's own first. One can type to find a city.
fn zone_row(w: &Rc<Window>, now: &Place) -> (adw::ComboRow, Rc<Vec<Place>>) {
    let mut zones: Vec<Place> = Vec::new();
    if let Some(name) = w.zone().iana_name() {
        zones.push(Place::Named(name.to_owned()));
    }
    zones.push(Place::Anywhere);
    if !zones.contains(now) {
        zones.push(now.clone());
    }
    let mut others: Vec<String> = jiff::tz::db().available().map(|name| name.as_str().to_owned()).collect();
    others.retain(|name| {
        name == "UTC" || name.contains('/') && !name.starts_with("Etc/") && !name.starts_with("SystemV/")
    });
    others.sort_by_key(|name| zone_name(name));
    others.dedup();
    for name in others {
        let zone = Place::Named(name);
        if !zones.contains(&zone) {
            zones.push(zone);
        }
    }
    let names: Vec<String> = zones
        .iter()
        .map(|zone| match zone {
            Place::Anywhere => "Wherever I am".to_owned(),
            // The city first, because the search looks at how a name begins.
            Place::Named(name) => match name.split_once('/') {
                Some((area, _)) => format!("{}, {area}", zone_name(name)),
                None => name.clone(),
            },
        })
        .collect();
    let model = gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let row = adw::ComboRow::builder().title("Time zone").model(&model).enable_search(true).build();
    row.set_expression(Some(gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        gtk::Expression::NONE,
        "string",
    )));
    row.set_selected(zones.iter().position(|zone| zone == now).unwrap_or(0) as u32);
    (row, Rc::new(zones))
}
