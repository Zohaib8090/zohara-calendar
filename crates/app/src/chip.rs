//! An event as it stands on the page.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use jiff::civil::DateTime;

use crate::board::{Board, Rect};
use crate::model::Item;
use crate::window::Window;
use crate::{colors, peek, words};

/// What to read aloud, and to show when the pointer rests on it.
pub fn describe(item: &Item, twelve: bool) -> String {
    let event = &item.instance;
    let mut text = name(item).to_owned();
    let read = |text: &str| zohara_calendar_client::moment::read(text);
    if item.instance.all_day {
        if let (Some(start), Some(end)) = (read(&event.start), read(&event.end)) {
            text.push_str(&format!("\n{}", words::span(&start, &end, twelve)));
        }
    } else {
        let (start, end) = (words::time(item.start.time(), twelve), words::time(item.end.time(), twelve));
        text.push_str(&format!("\n{}, {start}", words::date(item.first_day())));
        if item.end != item.start {
            text.push_str(&format!(" to {end}"));
        }
    }
    if !event.place.is_empty() {
        text.push_str(&format!("\n{}", event.place));
    }
    match event.status.as_str() {
        "tentative" => text.push_str("\nNot certain yet"),
        "cancelled" => text.push_str("\nCancelled"),
        _ => {}
    }
    text
}

pub fn name(item: &Item) -> &str {
    if item.instance.title.trim().is_empty() { "No title" } else { &item.instance.title }
}

pub fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
    label.set_single_line_mode(true);
    // Only as much as is there: a long title must not make the day wider.
    label.set_width_chars(0);
    label.add_css_class(class);
    label
}

/// The frame of an event: takes focus, answers the keyboard and is named for a
/// screen reader. The board that holds it handles the pointer.
fn frame(w: &Rc<Window>, item: &Item, vertical: bool, now: DateTime) -> gtk::Box {
    let twelve = w.prefs.borrow().twelve_hours;
    let direction = if vertical { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
    let frame = gtk::Box::builder()
        .orientation(direction)
        .focusable(true)
        .overflow(gtk::Overflow::Hidden)
        .accessible_role(gtk::AccessibleRole::Button)
        .css_classes(["event", &colors::class(&item.instance.color)])
        .build();
    let words = describe(item, twelve);
    frame.update_property(&[gtk::accessible::Property::Label(&words.replace('\n', ", "))]);
    frame.set_tooltip_text(Some(&words));
    if item.is_over(now) {
        frame.add_css_class("over");
    }
    if item.instance.status == "cancelled" {
        frame.add_css_class("cancelled");
    }
    let keys = gtk::EventControllerKey::new();
    let (weak, item) = (Rc::downgrade(w), item.clone());
    keys.connect_key_pressed(move |keys, key, _, _| {
        let (Some(w), Some(frame)) = (weak.upgrade(), keys.widget()) else { return glib::Propagation::Proceed };
        match key {
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space => {
                if let Some((board, rect)) = place_of(&frame) {
                    peek::details(&w, &board, rect, &item);
                }
            }
            gdk::Key::Delete | gdk::Key::BackSpace => w.delete(&item),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    frame.add_controller(keys);
    frame
}

/// The board that a widget is on, and where.
pub fn place_of(widget: &gtk::Widget) -> Option<(Board, Rect)> {
    let board = widget.parent().and_downcast::<Board>()?;
    let bounds = widget.compute_bounds(&board)?;
    let (x, y) = (f64::from(bounds.x()), f64::from(bounds.y()));
    Some((board, Rect::new(x, y, f64::from(bounds.width()), f64::from(bounds.height()))))
}

fn paint(frame: &gtk::Box, item: &Item) {
    if item.instance.background {
        frame.add_css_class("season");
        return;
    }
    frame.add_css_class(if item.instance.status == "tentative" { "outline" } else { "fill" });
}

/// What lies behind the days of a month. The board writes its name.
pub fn season(w: &Rc<Window>, item: &Item, now: DateTime) -> gtk::Box {
    let frame = frame(w, item, false, now);
    frame.add_css_class("season");
    frame
}

/// One line on a day, in the month and above the hours.
pub fn line(w: &Rc<Window>, item: &Item, ends: (bool, bool), narrow: bool, now: DateTime) -> gtk::Box {
    let (from_before, goes_on) = ends;
    let frame = frame(w, item, false, now);
    frame.set_spacing(5);
    if item.is_bar() {
        paint(&frame, item);
        if from_before {
            frame.add_css_class("from-before");
        }
        if goes_on {
            frame.add_css_class("goes-on");
        }
    } else {
        frame.add_css_class("line");
        let mark = colors::mark(&item.instance.color, 8);
        if item.instance.status == "tentative" {
            mark.add_css_class("hollow");
        }
        frame.append(&mark);
        let time = label(&words::time(item.start.time(), w.prefs.borrow().twelve_hours), "z-dim");
        time.add_css_class("when");
        time.set_ellipsize(pango::EllipsizeMode::None);
        // On a narrow day the name says more than the time.
        time.set_visible(!narrow);
        frame.append(&time);
    }
    let title = label(name(item), "name");
    title.set_hexpand(true);
    frame.append(&title);
    frame
}

/// A block among the hours, `height` high.
pub fn block(w: &Rc<Window>, item: &Item, height: f64, line: f64, now: DateTime) -> gtk::Box {
    let lines = ((height - 8.0) / line).floor() as i32;
    let frame = frame(w, item, lines >= 2, now);
    paint(&frame, item);
    frame.add_css_class("grid");
    let twelve = w.prefs.borrow().twelve_hours;
    let title = label(name(item), "name");
    frame.append(&title);
    if lines < 2 {
        frame.set_spacing(6);
        let time = label(&words::time(item.start.time(), twelve), "when");
        frame.append(&time);
        return frame;
    }
    frame.add_css_class("tall");
    if lines >= 3 {
        title.set_single_line_mode(false);
        title.set_wrap(true);
        title.set_wrap_mode(pango::WrapMode::WordChar);
        title.set_lines((lines - 1).min(3));
    }
    let time = format!("{} to {}", words::time(item.start.time(), twelve), words::time(item.end.time(), twelve));
    frame.append(&label(&time, "when"));
    if lines >= 4 && !item.instance.place.is_empty() {
        frame.append(&label(&item.instance.place, "place"));
    }
    frame
}
