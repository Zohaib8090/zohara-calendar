//! The small windows beside an event or a day: a quick look, a quick add, and
//! everything on a day that has more than fits.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{glib, pango};
use jiff::ToSpan;
use jiff::civil::{Date, DateTime, Time};
use zohara_calendar_client::{Changes, Event, moment};

use crate::board::{Board, Rect};
use crate::form::{self, Draft};
use crate::model::{Item, at_minute};
use crate::window::Window;
use crate::{chip, colors, words};

/// When a new event would be, on the clock here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Start {
    pub start: DateTime,
    /// Of whole days, the midnight after the last one.
    pub end: DateTime,
    pub all_day: bool,
}

impl Start {
    pub fn days(w: &Rc<Window>, first: Date, last: Date, all_day: bool) -> Self {
        if all_day {
            let end = last.tomorrow().unwrap_or(last);
            return Start { start: at_minute(first, 0), end: at_minute(end, 0), all_day };
        }
        // The next full hour today, and the morning on other days.
        let now = w.now();
        let hour = if first == now.date() { (i32::from(now.hour()) + 1).min(23) } else { 9 };
        Start { start: at_minute(first, hour * 60), end: at_minute(first, hour * 60 + 60), all_day }
    }
}

fn popover(board: &Board, rect: Rect, child: &impl IsA<gtk::Widget>) -> gtk::Popover {
    // Beside a bar as wide as the week there is no room.
    let rect = Rect { w: rect.w.min(f64::from(board.width()) / 3.0), ..rect };
    let popover = gtk::Popover::builder().child(child).position(gtk::PositionType::Right).build();
    popover.set_parent(board);
    // Point into what can be seen: a day can be taller than the window.
    popover.set_pointing_to(Some(&visible(board, rect).gdk()));
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        // After the button that closed it has done its work.
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover
}

fn visible(board: &Board, rect: Rect) -> Rect {
    let Some(scroll) = board.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>() else {
        return rect;
    };
    let adjustment = scroll.vadjustment();
    let (top, bottom) = (adjustment.value(), adjustment.value() + adjustment.page_size());
    let y = rect.y.clamp(top, bottom - 1.0);
    Rect { y, h: (rect.y + rect.h).min(bottom).max(y + 1.0) - y, ..rect }
}

pub fn time_box(time: Time, twelve: bool, name: &str) -> gtk::Entry {
    let entry = gtk::Entry::builder().text(words::time(time, twelve)).width_chars(6).max_width_chars(8).build();
    entry.set_css_classes(&["timebox", "when"]);
    entry.update_property(&[gtk::accessible::Property::Label(name)]);
    entry.connect_changed(|entry| {
        if words::read_time(&entry.text()).is_some() {
            entry.remove_css_class("error");
        } else {
            entry.add_css_class("error");
        }
    });
    entry
}

pub fn calendar_menu(w: &Rc<Window>, now: &str) -> gtk::DropDown {
    let calendars = w.own_calendars();
    let names: Vec<&str> = calendars.iter().map(|c| c.name.as_str()).collect();
    let menu = gtk::DropDown::from_strings(&names);
    let at = calendars.iter().position(|c| if now.is_empty() { c.default } else { c.id == now });
    menu.set_selected(at.unwrap_or(0) as u32);
    menu.update_property(&[gtk::accessible::Property::Label("Calendar")]);
    menu
}

/// A new event with no more than its name, when and which calendar.
pub fn add(w: &Rc<Window>, board: &Board, rect: Rect, start: Start) {
    let twelve = w.prefs.borrow().twelve_hours;
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).width_request(300).build();
    crate::window::margins(&page, 8);
    let title = gtk::Entry::builder().placeholder_text("What is it?").activates_default(true).build();
    title.update_property(&[gtk::accessible::Property::Label("Title")]);
    page.append(&title);

    let last = start.end.date().checked_sub(1.day()).unwrap_or(start.end.date());
    let days = if start.all_day && last > start.start.date() {
        format!("{} to {}", words::date(start.start.date()), words::date(last))
    } else {
        words::long_date(start.start.date())
    };
    let day = chip::label(&days, "z-section");
    let when = gtk::Box::new(gtk::Orientation::Vertical, 8);
    when.append(&day);
    let from = time_box(start.start.time(), twelve, "Starts");
    let to = time_box(start.end.time(), twelve, "Ends");
    if start.all_day {
        when.append(&chip::label("All day", "z-dim"));
    } else {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&from);
        row.append(&gtk::Label::new(Some("to")));
        row.append(&to);
        when.append(&row);
        for entry in [&from, &to] {
            entry.set_activates_default(true);
        }
        keep_length(&from, &to, twelve);
    }
    page.append(&when);
    let calendar = calendar_menu(w, "");
    if w.own_calendars().len() > 1 {
        page.append(&calendar);
    }

    let foot = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
    let more = gtk::Button::builder().label("More details").css_classes(["flat"]).build();
    let save = gtk::Button::builder().label("Add").css_classes(["z-main"]).build();
    foot.append(&more);
    foot.append(&save);
    page.append(&foot);

    let popover = popover(board, rect, &page);
    popover.set_default_widget(Some(&save));
    let read = {
        let (w, title) = (Rc::downgrade(w), title.clone());
        move || -> Option<(Start, String, String)> {
            let w = w.upgrade()?;
            let mut when = start;
            if !start.all_day {
                let (a, b) = (words::read_time(&from.text())?, words::read_time(&to.text())?);
                when.start = start.start.date().to_datetime(a);
                when.end = start.start.date().to_datetime(b);
                if when.end < when.start {
                    // Past midnight, as in 22:00 to 01:00.
                    when.end = when.end.checked_add(1.day()).ok()?;
                }
            }
            let calendar = w.own_calendars().get(calendar.selected() as usize).map(|c| c.id.clone());
            Some((when, title.text().trim().to_owned(), calendar.unwrap_or_default()))
        }
    };
    let weak = Rc::downgrade(w);
    save.connect_clicked(glib::clone!(
        #[strong]
        read,
        #[weak]
        title,
        #[weak]
        popover,
        move |_| {
            let (Some(w), Some((when, name, calendar))) = (weak.upgrade(), read()) else { return };
            if name.is_empty() {
                title.grab_focus();
                return;
            }
            popover.popdown();
            let changes = Changes {
                title: Some(name),
                start: Some(w.moment(when.start, when.all_day)),
                end: Some(w.moment(when.end, when.all_day)),
                ..Changes::default()
            };
            w.create(calendar, changes);
        }
    ));
    let weak = Rc::downgrade(w);
    more.connect_clicked(glib::clone!(
        #[weak]
        popover,
        move |_| {
            let Some(w) = weak.upgrade() else { return };
            let (when, title, calendar) = read().unwrap_or((start, String::new(), String::new()));
            popover.popdown();
            form::open(&w, Draft::new(&w, when, title, calendar));
        }
    ));
    popover.popup();
    title.grab_focus();
}

/// Moves the end along when the start changes.
pub fn keep_length(from: &gtk::Entry, to: &gtk::Entry, twelve: bool) {
    let last = std::cell::Cell::new(words::read_time(&from.text()));
    from.connect_changed(glib::clone!(
        #[weak]
        to,
        move |from| {
            let Some(new) = words::read_time(&from.text()) else { return };
            if let (Some(old), Some(end)) = (last.replace(Some(new)), words::read_time(&to.text())) {
                let end = end.wrapping_add(old.duration_until(new));
                to.set_text(&words::time(end, twelve));
            }
        }
    ));
}

fn line(icon: &str, name: &str, child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let image = gtk::Image::builder().icon_name(icon).valign(gtk::Align::Start).css_classes(["z-dim"]).build();
    image.set_margin_top(2);
    image.set_tooltip_text(Some(name));
    row.append(&image);
    row.append(child);
    row
}

fn text(text: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).wrap(true).selectable(false).hexpand(true).build();
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_max_width_chars(36);
    label
}

/// Everything about one event, and what can be done with it.
pub fn details(w: &Rc<Window>, board: &Board, rect: Rect, item: &Item) {
    let (w, board, item) = (w.clone(), board.clone(), item.clone());
    glib::spawn_future_local(async move {
        let (id, occurrence) = (item.instance.id.clone(), item.instance.occurrence.clone());
        let event = w.service.call(|api| async move { api.get_event(&id, &occurrence).await }).await;
        match event {
            Ok(event) if board.root().is_some() => show_details(&w, &board, rect, &item, event),
            Ok(_) => {}
            Err(error) => w.trouble(&error),
        }
    });
}

fn show_details(w: &Rc<Window>, board: &Board, rect: Rect, item: &Item, event: Event) {
    let twelve = w.prefs.borrow().twelve_hours;
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).width_request(300).build();
    crate::window::margins(&page, 8);

    let title = text(chip::name(item));
    title.add_css_class("z-heading");
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let mark = colors::mark(&item.instance.color, 14);
    mark.set_valign(gtk::Align::Start);
    mark.set_margin_top(5);
    mark.set_margin_start(1);
    mark.set_margin_end(1);
    head.append(&mark);
    head.append(&title);
    page.append(&head);

    if let (Some(start), Some(end)) = (moment::read(&event.start), moment::read(&event.end)) {
        let here = if event.all_day {
            words::span(&start, &end, twelve)
        } else {
            let wall = zohara_calendar_client::core::When::Floating;
            words::span(&wall(item.start), &wall(item.end), twelve)
        };
        let mut lines = here;
        let home = w.zone().iana_name().map(str::to_owned);
        if let Some(zone) = start.zone().filter(|zone| Some(zone.name()) != home.as_deref()) {
            lines.push_str(&format!("\n{} in {}", words::span(&start, &end, twelve), form::zone_name(zone.name())));
        }
        if w.prefs.borrow().hijri
            && let Some(hijri) = words::hijri(item.first_day(), w.hijri_adjust())
        {
            lines.push_str(&format!("\n{hijri}"));
        }
        page.append(&line("document-open-recent-symbolic", "When", &text(&lines)));
    }
    if !event.repeat.is_empty() {
        let mut repeat = words::repeat(&event.repeat, &event.start);
        if event.changed {
            repeat.push_str("\nThis day was changed on its own");
        }
        page.append(&line("view-refresh-symbolic", "Repeats", &text(&repeat)));
    }
    if !event.place.is_empty() {
        page.append(&line("mark-location-symbolic", "Place", &text(&event.place)));
    }
    if !event.link.is_empty() {
        let link = text("");
        let safe = ["http://", "https://", "mailto:"].iter().any(|kind| event.link.starts_with(kind));
        let shown = glib::markup_escape_text(&event.link);
        // Other kinds of link could start a program, so those are only text.
        if safe {
            link.set_markup(&format!("<a href=\"{shown}\">{shown}</a>"));
        } else {
            link.set_text(&event.link);
        }
        page.append(&line("insert-link-symbolic", "Link", &link));
    }
    if !event.reminders.is_empty() {
        let words = |minutes: &i32| {
            if event.all_day { words::day_reminder(*minutes, twelve) } else { words::reminder(*minutes) }
        };
        let reminders: Vec<String> = event.reminders.iter().map(words).collect();
        page.append(&line("alarm-symbolic", "Reminders", &text(&reminders.join("\n"))));
    }
    if !event.notes.trim().is_empty() {
        let notes = text(event.notes.trim());
        notes.set_lines(8);
        notes.set_ellipsize(pango::EllipsizeMode::End);
        page.append(&line("view-list-symbolic", "Notes", &notes));
    }
    let calendar = w.calendars.borrow().iter().find(|c| c.id == event.calendar).cloned();
    let (name, account) = calendar.map(|c| (c.name, c.account)).unwrap_or_default();
    let is_copy = !account.is_empty();
    let mut about = vec![name];
    if is_copy && about[0] != account {
        about.push(account);
    }
    if !event.busy && (is_copy || !event.read_only) {
        about.push("shown as free".into());
    }
    match event.status.as_str() {
        "tentative" => about.push("not certain yet".into()),
        "cancelled" => about.push("cancelled".into()),
        _ => {}
    }
    page.append(&line("x-office-calendar-symbolic", "Calendar", &text(&about.join(", "))));

    let foot = gtk::Box::builder().spacing(4).margin_top(4).build();
    let button = |icon: &str, name: &str| {
        let button = gtk::Button::builder().icon_name(icon).tooltip_text(name).css_classes(["flat"]).build();
        button.update_property(&[gtk::accessible::Property::Label(name)]);
        button
    };
    let (delete, copy) = (button("user-trash-symbolic", "Delete"), button("edit-copy-symbolic", "Make a copy"));
    let edit = gtk::Button::builder().label("Edit").css_classes(["z-main"]).hexpand(true).build();
    edit.set_halign(gtk::Align::End);
    foot.append(&delete);
    foot.append(&copy);
    foot.append(&edit);
    delete.set_visible(!event.read_only);
    edit.set_visible(!event.read_only);
    page.append(&foot);

    let popover = popover(board, rect, &page);
    let act = |button: &gtk::Button, act: crate::window::Act| {
        let weak = Rc::downgrade(w);
        button.connect_clicked(glib::clone!(
            #[weak]
            popover,
            move |_| {
                popover.popdown();
                if let Some(w) = weak.upgrade() {
                    act(&w);
                }
            }
        ));
    };
    let event_is_fixed = event.read_only;
    let one = item.clone();
    act(&delete, Box::new(move |w| w.delete(&one)));
    let one = event.clone();
    act(&copy, Box::new(move |w| form::open(w, Draft::copy(&one))));
    act(&edit, Box::new(move |w| form::open(w, Draft::edit(&event))));
    popover.popup();
    if event_is_fixed {
        copy.grab_focus();
    } else {
        edit.grab_focus();
    }
}

/// Everything on one day.
pub fn whole_day(w: &Rc<Window>, board: &Board, rect: Rect, day: Date) {
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).width_request(340).build();
    crate::window::margins(&page, 4);
    let title = chip::label(&words::long_date(day), "z-section");
    crate::window::margins(&title, 6);
    page.append(&title);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let popover = popover(board, rect, &page);
    let items = w.items.borrow().clone();
    let mut here: Vec<&Item> = items.iter().filter(|i| (i.first_day()..=i.last_day()).contains(&day)).collect();
    here.sort_by_key(|item| (!item.is_bar(), item.start));
    for item in here {
        let row = crate::agenda::row(w, item, day);
        let (weak, item, board) = (Rc::downgrade(w), item.clone(), board.clone());
        row.connect_clicked(glib::clone!(
            #[weak]
            popover,
            move |_| {
                popover.popdown();
                if let Some(w) = weak.upgrade() {
                    details(&w, &board, rect, &item);
                }
            }
        ));
        list.append(&row);
    }
    let scroll = gtk::ScrolledWindow::builder().child(&list).propagate_natural_height(true).max_content_height(360);
    page.append(&scroll.hscrollbar_policy(gtk::PolicyType::Never).build());
    popover.popup();
}
