//! What is coming, as a list by day. Search answers in the same list.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use jiff::ToSpan;
use jiff::civil::Date;

use crate::board::Board;
use crate::model::Item;
use crate::window::Window;
use crate::{chip, colors, peek, words};

/// How many days are looked through at a time.
pub const STEP: i32 = 60;

pub struct Agenda {
    pub root: gtk::ScrolledWindow,
    list: gtk::Box,
    /// The list lies on a board, which the small windows can hang on.
    board: Board,
    pub days: Cell<i32>,
    top: RefCell<Option<Date>>,
}

impl Agenda {
    pub fn new() -> Self {
        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        crate::window::margins(&list, 16);
        let clamp = adw::Clamp::builder().child(&list).maximum_size(760).build();
        let root = gtk::ScrolledWindow::builder().child(&clamp).hscrollbar_policy(gtk::PolicyType::Never).build();
        Agenda { root, list, board: Board::default(), days: Cell::new(STEP), top: RefCell::default() }
    }

    fn clear(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.board.clear();
        self.list.append(&self.board);
    }

    /// The days from `first` that have something, and `today` always.
    pub fn fill(&self, w: &Rc<Window>, first: Date, today: Date) {
        if self.top.replace(Some(first)) != Some(first) {
            self.root.vadjustment().set_value(0.0);
        }
        self.clear();
        let items = w.items.borrow().clone();
        let mut empty = true;
        for n in 0..self.days.get() {
            let Ok(day) = first.checked_add(n.days()) else { break };
            let on = |i: &&Item| {
                if i.instance.background {
                    // Once, where it begins or the list does.
                    return i.first_day().max(first) == day;
                }
                i.first_day() == day || i.is_bar() && (i.first_day()..=i.last_day()).contains(&day)
            };
            let mut here: Vec<&Item> = items.iter().filter(on).collect();
            if here.is_empty() && day != today {
                continue;
            }
            here.sort_by_key(|item| (!item.is_bar(), item.start));
            empty &= here.is_empty();
            self.put_day(w, day, today, &here);
        }
        let last = first.checked_add((self.days.get() - 1).days()).unwrap_or(first);
        let end = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(16).build();
        let words = if empty { "Nothing planned" } else { "Nothing more" };
        let note = gtk::Label::new(Some(&format!("{words} until {}", words::date(last))));
        note.add_css_class("z-dim");
        end.append(&note);
        let more = gtk::Button::builder().label("Look further").halign(gtk::Align::Center).build();
        let weak = Rc::downgrade(w);
        more.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.agenda.days.set(w.agenda.days.get() + STEP);
                w.reload();
            }
        });
        end.append(&more);
        self.list.append(&end);
    }

    /// What a search found.
    pub fn found(&self, w: &Rc<Window>, text: &str, items: &[Item], today: Date) {
        self.clear();
        self.top.take();
        self.root.vadjustment().set_value(0.0);
        if items.is_empty() {
            let note = gtk::Label::new(Some(&format!("Nothing found for “{text}”")));
            note.set_margin_top(48);
            note.add_css_class("z-dim");
            self.list.append(&note);
        }
        let mut from = 0;
        while from < items.len() {
            let day = items[from].first_day();
            let count = items[from..].iter().take_while(|item| item.first_day() == day).count();
            let here: Vec<&Item> = items[from..from + count].iter().collect();
            self.put_day(w, day, today, &here);
            from += count;
        }
    }

    fn put_day(&self, w: &Rc<Window>, day: Date, today: Date, items: &[&Item]) {
        let row = gtk::Box::builder().spacing(16).css_classes(["agenda-day"]).build();
        if day == today {
            row.add_css_class("today");
        }
        let date = gtk::Box::builder().spacing(10).width_request(150).valign(gtk::Align::Start).build();
        let number = gtk::Label::builder().label(day.day().to_string()).width_chars(2).xalign(1.0).build();
        number.set_css_classes(&["agenda-number", "numbers"]);
        date.append(&number);
        let names = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).build();
        let name = words::near(day, today).map_or_else(|| words::weekday(day.weekday()).to_owned(), str::to_owned);
        let name = chip::label(&name, "z-section");
        name.add_css_class("agenda-name");
        names.append(&name);
        let form = if day.year() == today.year() { "%B" } else { "%B %Y" };
        let mut month = day.strftime(form).to_string();
        let prefs = w.prefs.borrow().clone();
        if prefs.hijri
            && let Some(hijri) = words::hijri(day, w.hijri_adjust())
        {
            month.push_str(&format!("\n{hijri}"));
        }
        let month = gtk::Label::builder().label(month).xalign(0.0).css_classes(["z-dim", "z-small"]).build();
        names.append(&month);
        date.append(&names);
        row.append(&date);

        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
        if items.is_empty() {
            let note = chip::label("Nothing planned", "z-dim");
            note.set_margin_top(10);
            list.append(&note);
        }
        for item in items {
            let button = self::row(w, item, day);
            let (weak, item, board) = (Rc::downgrade(w), (*item).clone(), self.board.clone());
            button.connect_clicked(move |button| {
                let (Some(w), Some(at)) = (weak.upgrade(), button.compute_bounds(&board)) else { return };
                let (x, y, h) = (f64::from(at.x()), f64::from(at.y()), f64::from(at.height()));
                // Beside the title, not at the far end of the row.
                let rect = crate::board::Rect::new(x, y, f64::from(at.width()).min(320.0), h);
                peek::details(&w, &board, rect, &item);
            });
            list.append(&button);
        }
        row.append(&list);
        self.list.append(&row);
    }
}

/// One event on one line: when, what and where.
pub fn row(w: &Rc<Window>, item: &Item, day: Date) -> gtk::Button {
    let twelve = w.prefs.borrow().twelve_hours;
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let mark = colors::mark(&item.instance.color, 10);
    if item.instance.status == "tentative" {
        mark.add_css_class("hollow");
    }
    line.append(&mark);
    let when = if item.instance.background {
        format!("Until {}", item.last_day().strftime("%-d %b"))
    } else if item.is_bar() {
        "All day".to_owned()
    } else {
        let end = if item.end == item.start { String::new() } else { format!(" to {}", clock(item.end, twelve)) };
        format!("{}{end}", clock(item.start, twelve))
    };
    let when = gtk::Label::builder().label(when).xalign(0.0).width_chars(if twelve { 18 } else { 13 }).build();
    when.set_css_classes(&["when", "z-dim"]);
    line.append(&when);
    let title = chip::label(chip::name(item), "name");
    title.set_halign(gtk::Align::Start);
    title.set_hexpand(item.instance.place.is_empty());
    line.append(&title);
    if !item.instance.place.is_empty() {
        let place = chip::label(&item.instance.place, "z-dim");
        place.set_hexpand(true);
        place.set_halign(gtk::Align::Start);
        line.append(&place);
    }
    if item.instance.repeats {
        let icon = gtk::Image::builder().icon_name("view-refresh-symbolic").pixel_size(12).css_classes(["z-dim"]);
        line.append(&icon.tooltip_text("Repeats").build());
    }
    let button = gtk::Button::builder().child(&line).css_classes(["flat", "agenda-row"]).build();
    let now = w.now();
    if item.is_over(now) && day <= now.date() {
        button.add_css_class("over");
    }
    if item.instance.status == "cancelled" {
        button.add_css_class("cancelled");
    }
    button.update_property(&[gtk::accessible::Property::Label(&chip::describe(item, twelve).replace('\n', ", "))]);
    let keys = gtk::EventControllerKey::new();
    let (weak, item) = (Rc::downgrade(w), item.clone());
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Delete
            && let Some(w) = weak.upgrade()
        {
            w.delete(&item);
            return gtk::glib::Propagation::Stop;
        }
        gtk::glib::Propagation::Proceed
    });
    button.add_controller(keys);
    button
}

fn clock(at: jiff::civil::DateTime, twelve: bool) -> String {
    words::time(at.time(), twelve)
}
