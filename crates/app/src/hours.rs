//! One day or one week by the hour.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use jiff::ToSpan;
use jiff::civil::{Date, DateTime, Time};

use crate::board::{Board, Rect, line_height};
use crate::days::Days;
use crate::model::{self, Item, at_minute, snap};
use crate::window::Window;
use crate::{chip, peek, words};

pub struct Hours {
    pub root: gtk::Box,
    pub head: Rc<Days>,
    pub board: Board,
    scroll: gtk::ScrolledWindow,
    days: RefCell<Vec<Date>>,
    items: RefCell<Vec<(gtk::Widget, Item, usize)>>,
    /// Room for the hours, and the height of one.
    gutter: Cell<f64>,
    hour: Cell<f64>,
    drag: RefCell<Option<Drag>>,
    opened: Cell<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Grip {
    New,
    Whole,
    Start,
    End,
}

struct Drag {
    grip: Grip,
    column: usize,
    /// Minutes, where it was taken.
    minute: f64,
    item: Option<Item>,
    widget: Option<gtk::Widget>,
    ghost: Option<(gtk::Box, gtk::Label)>,
    /// The day and the minutes that it would get, if it moved at all.
    to: Option<(usize, i32, i32)>,
}

/// How near an edge the pointer has to be to change the length.
const EDGE: f64 = 6.0;

pub fn is_touch(gesture: &gtk::GestureDrag) -> bool {
    gesture.device().is_some_and(|device| device.source() == gdk::InputSource::Touchscreen)
}

impl Hours {
    pub fn new() -> Self {
        let head = Rc::new(Days::new(true));
        let board = Board::default();
        board.set_hexpand(true);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&board)
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&head.board);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&scroll);
        Hours {
            root,
            head,
            board,
            scroll,
            days: RefCell::default(),
            items: RefCell::default(),
            gutter: Cell::new(56.0),
            hour: Cell::new(48.0),
            drag: RefCell::default(),
            opened: Cell::new(false),
        }
    }

    pub fn fill(&self, w: &Rc<Window>, first: Date, count: usize, now: DateTime) {
        let focus = self
            .items
            .borrow()
            .iter()
            .find(|(widget, ..)| widget.has_focus())
            .map(|(_, item, _)| (item.instance.id.clone(), item.instance.occurrence.clone()));
        self.drag.take();
        self.board.clear();
        self.items.take();
        let days: Vec<Date> = (0..count as i64).filter_map(|n| first.checked_add(n.days()).ok()).collect();
        *self.days.borrow_mut() = days.clone();
        let twelve = w.prefs.borrow().twelve_hours;
        let line = line_height(&self.board);
        let widest = self.board.create_pango_layout(Some(if twelve { "12 AM" } else { "00:00" })).pixel_size().0;
        let (gutter, hour) = (f64::from(widest) + 14.0, (line * 3.0).max(48.0).round());
        self.gutter.set(gutter);
        self.hour.set(hour);
        self.board.set_height((hour * 24.0) as i32);
        self.head.fill(w, vec![first], count, gutter, None, now);

        for at in 1..24 {
            let label = gtk::Label::new(Some(&words::time(Time::constant(at, 0, 0, 0), twelve)));
            label.add_css_class("hour");
            label.set_xalign(1.0);
            let y = f64::from(at) * hour;
            // The line of now says the time itself; two would overlap.
            let near = days.contains(&now.date()) && (minute_of(now) / 60.0 * hour - y).abs() < line;
            self.board.put(&label, move |_, _| {
                if near { Rect::default() } else { Rect::new(0.0, y - line / 2.0, gutter - 8.0, line) }
            });
        }
        let all = w.items.borrow().clone();
        for (column, day) in days.iter().enumerate() {
            for block in model::blocks(&all, *day) {
                let item = &all[block.item];
                let (y, height) = (f64::from(block.from) / 60.0 * hour, f64::from(block.to - block.from) / 60.0 * hour);
                let widget = chip::block(w, item, height, line, now);
                self.board.put(&widget, move |width, _| {
                    let day = (width - gutter) / count as f64;
                    let x = gutter + day * column as f64 + 2.0 + (day - 8.0) * block.left;
                    Rect::new(x, y + 1.0, (day - 8.0) * block.width - 1.0, height - 1.0)
                });
                self.items.borrow_mut().push((widget.upcast(), item.clone(), column));
            }
        }
        self.board.set_paint(move |pen, width, height| {
            for at in 1..24 {
                pen.fill(Rect::new(gutter, f64::from(at) * hour, width - gutter, 1.0), 0.09);
            }
            for column in 0..count {
                let x = gutter + (width - gutter) / count as f64 * column as f64;
                pen.fill(Rect::new(x, 0.0, 1.0, height), 0.1);
            }
        });
        if let Some(column) = days.iter().position(|day| *day == now.date()) {
            self.put_now(column, count, now, twelve, line);
        }
        if !self.opened.replace(true) {
            // Begin with the working day in view, not with midnight.
            let from = if days.contains(&now.date()) { (minute_of(now) / 60.0 - 2.0).clamp(0.0, 14.0) } else { 7.5 };
            let adjustment = self.scroll.vadjustment();
            glib::timeout_add_local_once(std::time::Duration::from_millis(60), move || {
                adjustment.set_value(from * hour)
            });
        }
        let items = self.items.borrow();
        let same =
            |i: &Item| focus.as_ref().is_some_and(|f| *f == (i.instance.id.clone(), i.instance.occurrence.clone()));
        if let Some((widget, ..)) = items.iter().find(|(_, item, _)| same(item)) {
            widget.grab_focus();
        }
    }

    fn put_now(&self, column: usize, count: usize, now: DateTime, twelve: bool, line: f64) {
        let (gutter, y) = (self.gutter.get(), minute_of(now) / 60.0 * self.hour.get());
        let time = gtk::Label::new(Some(&words::time(now.time(), twelve).replace(" AM", "").replace(" PM", "")));
        time.set_css_classes(&["now-time", "when"]);
        time.set_xalign(1.0);
        self.board.put(&time, move |_, _| Rect::new(0.0, y - line / 2.0, gutter - 8.0, line));
        let bar = gtk::Box::builder().css_classes(["now"]).can_target(false).build();
        self.board.put(&bar, move |width, _| {
            let day = (width - gutter) / count as f64;
            Rect::new(gutter + day * column as f64, y - 1.0, day, 2.0)
        });
    }

    /// The column and the minute under a point, held inside the page.
    fn at(&self, x: f64, y: f64) -> (usize, f64) {
        let count = self.days.borrow().len().max(1);
        let day = (f64::from(self.board.width()) - self.gutter.get()) / count as f64;
        let column = ((x - self.gutter.get()) / day.max(1.0)).floor().clamp(0.0, count as f64 - 1.0);
        (column as usize, (y / self.hour.get() * 60.0).clamp(0.0, 1440.0))
    }

    fn rect(&self, column: usize, from: i32, to: i32) -> Rect {
        let count = self.days.borrow().len().max(1);
        let day = (f64::from(self.board.width()) - self.gutter.get()) / count as f64;
        let y = |minute: i32| f64::from(minute) / 60.0 * self.hour.get();
        Rect::new(self.gutter.get() + day * column as f64 + 2.0, y(from), day - 6.0, y(to) - y(from))
    }

    fn hit(&self, x: f64, y: f64) -> Option<(gtk::Widget, Item, usize)> {
        let mut widget = self.board.pick(x, y, gtk::PickFlags::DEFAULT)?;
        while widget.parent().as_ref() != Some(self.board.upcast_ref()) {
            widget = widget.parent()?;
        }
        self.items.borrow().iter().find(|(other, ..)| *other == widget).cloned()
    }

    fn grip(&self, x: f64, y: f64) -> Option<(Grip, gtk::Widget, Item)> {
        let (widget, item, column) = self.hit(x, y)?;
        let (_, rect) = chip::place_of(&widget)?;
        let day = *self.days.borrow().get(column)?;
        // Small blocks can only be moved, or there would be nothing to hold.
        let grip = if rect.h < 3.0 * EDGE {
            Grip::Whole
        } else if y > rect.y + rect.h - EDGE && item.last_day() == day {
            Grip::End
        } else if y < rect.y + EDGE && item.first_day() == day {
            Grip::Start
        } else {
            Grip::Whole
        };
        Some((grip, widget, item))
    }

    pub fn connect(self: &Rc<Self>, w: &Rc<Window>) {
        self.head.connect(w);
        let pointer = gtk::EventControllerMotion::new();
        pointer.connect_motion(glib::clone!(
            #[strong(rename_to = hours)]
            self,
            move |_, x, y| {
                if hours.drag.borrow().is_none() {
                    let edge = matches!(hours.grip(x, y), Some((Grip::Start | Grip::End, ..)));
                    hours.board.set_cursor_from_name(edge.then_some("ns-resize"));
                }
            }
        ));
        self.board.add_controller(pointer);

        let gesture = gtk::GestureDrag::builder().button(gdk::BUTTON_PRIMARY).build();
        gesture.connect_drag_begin(glib::clone!(
            #[strong(rename_to = hours)]
            self,
            move |gesture, x, y| {
                if x < hours.gutter.get() {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                let (column, minute) = hours.at(x, y);
                let (grip, widget, item) = match hours.grip(x, y) {
                    Some((grip, widget, item)) => (grip, Some(widget), Some(item)),
                    None => (Grip::New, None, None),
                };
                *hours.drag.borrow_mut() = Some(Drag { grip, column, minute, item, widget, ghost: None, to: None });
            }
        ));
        let weak = Rc::downgrade(w);
        gesture.connect_drag_update(glib::clone!(
            #[strong(rename_to = hours)]
            self,
            move |gesture, dx, dy| {
                let mut drag = hours.drag.borrow_mut();
                let (Some(drag), Some((x, y))) = (drag.as_mut(), gesture.start_point()) else { return };
                if drag.to.is_none() && dx.hypot(dy) < 6.0 || is_touch(gesture) {
                    return;
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let (column, minute) = hours.at(x + dx, y + dy);
                let to = hours.target(drag, column, minute);
                if drag.to == Some(to) {
                    return;
                }
                drag.to = Some(to);
                if let Some((ghost, _)) = drag.ghost.take() {
                    hours.board.take(&ghost);
                }
                if let Some(widget) = &drag.widget {
                    widget.add_css_class("moving");
                }
                let twelve = weak.upgrade().is_some_and(|w| w.prefs.borrow().twelve_hours);
                let clock = |minute: i32| words::time(at_minute(Date::constant(2000, 1, 1), minute).time(), twelve);
                let label = chip::label(&format!("{} to {}", clock(to.1), clock(to.2)), "when");
                label.set_yalign(0.0);
                let ghost = gtk::Box::builder().css_classes(["ghost"]).can_target(false).build();
                ghost.append(&label);
                let rect = hours.rect(to.0, to.1.max(0), to.2.min(1440).max(to.1 + 15));
                hours.board.put(&ghost, move |_, _| rect);
                drag.ghost = Some((ghost, label));
            }
        ));
        let weak = Rc::downgrade(w);
        gesture.connect_drag_end(glib::clone!(
            #[strong(rename_to = hours)]
            self,
            move |_, _, _| {
                let Some(drag) = hours.drag.take() else { return };
                hours.drop_ghost(&drag);
                let Some(w) = weak.upgrade() else { return };
                match (&drag.item, drag.to) {
                    (Some(item), None) => {
                        if let Some((board, rect)) = drag.widget.as_ref().and_then(chip::place_of) {
                            peek::details(&w, &board, rect, item);
                        }
                    }
                    (Some(item), Some((column, from, to))) => {
                        let Some(day) = hours.days.borrow().get(column).copied() else { return };
                        let (start, end) = (at_minute(day, from), at_minute(day, to));
                        let minutes = |a: DateTime, b: DateTime| a.duration_until(b).as_mins();
                        let (first, last) = match drag.grip {
                            Grip::Start => (minutes(item.start, start), 0),
                            Grip::End => (0, minutes(item.end, end)),
                            _ => (minutes(item.start, start), minutes(item.start, start)),
                        };
                        if (first, last) != (0, 0) {
                            w.shift(item, first, last - first);
                        }
                    }
                    (None, to) => {
                        // A click takes the half hour it is in, for an hour.
                        let from = ((drag.minute / 30.0).floor() as i32 * 30).min(1410);
                        let (column, from, to) = to.unwrap_or((drag.column, from, (from + 60).min(1440)));
                        let Some(day) = hours.days.borrow().get(column).copied() else { return };
                        w.date.set(day);
                        let start =
                            peek::Start { start: at_minute(day, from), end: at_minute(day, to), all_day: false };
                        peek::add(&w, &hours.board, hours.rect(column, from, to), start);
                    }
                }
            }
        ));
        gesture.connect_cancel(glib::clone!(
            #[strong(rename_to = hours)]
            self,
            move |_, _| {
                if let Some(drag) = hours.drag.take() {
                    hours.drop_ghost(&drag);
                }
            }
        ));
        self.board.add_controller(gesture);
    }

    fn drop_ghost(&self, drag: &Drag) {
        if let Some((ghost, _)) = &drag.ghost {
            self.board.take(ghost);
        }
        if let Some(widget) = &drag.widget {
            widget.remove_css_class("moving");
        }
    }

    /// The day and minutes that a drag to this place means.
    fn target(&self, drag: &Drag, column: usize, minute: f64) -> (usize, i32, i32) {
        let days = self.days.borrow();
        let length = |item: &Item| item.start.duration_until(item.end).as_mins() as i32;
        match (&drag.item, drag.grip) {
            (Some(item), Grip::Start) => {
                let day = days[drag.column];
                let end = day.to_datetime(Time::midnight()).duration_until(item.end).as_mins() as i32;
                (drag.column, snap(minute).min(end - 15), end)
            }
            (Some(item), Grip::End) => {
                let day = days[drag.column];
                let start = day.to_datetime(Time::midnight()).duration_until(item.start).as_mins() as i32;
                (drag.column, start, snap(minute).max(start + 15))
            }
            (Some(item), _) => {
                let held = day_minutes(days[drag.column], item.start);
                let from = snap(f64::from(held) + minute - drag.minute).min(1425);
                (column, from, from + length(item))
            }
            (None, _) => {
                let (a, b) = (snap(drag.minute), snap(minute));
                (drag.column, a.min(b).min(1425), a.max(b).max(a.min(b) + 15))
            }
        }
    }
}

fn day_minutes(day: Date, at: DateTime) -> i32 {
    day.to_datetime(Time::midnight()).duration_until(at).as_mins() as i32
}

fn minute_of(now: DateTime) -> f64 {
    f64::from(now.hour()) * 60.0 + f64::from(now.minute())
}
