//! The small month in the sidebar.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use jiff::ToSpan;
use jiff::civil::Date;

use crate::model;
use crate::window::Window;
use crate::words;

pub struct Mini {
    pub root: gtk::Box,
    title: gtk::Label,
    grid: gtk::Grid,
    /// The month on show, which may be another than in the window.
    month: Cell<Date>,
}

impl Mini {
    pub fn new(month: Date) -> Self {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).css_classes(["mini"]).build();
        let title = gtk::Label::builder().xalign(0.0).hexpand(true).css_classes(["z-section"]).build();
        let grid = gtk::Grid::builder().column_homogeneous(true).row_spacing(2).column_spacing(2).build();
        Mini { root, title, grid, month: Cell::new(month) }
    }

    pub fn connect(&self, w: &Rc<Window>) {
        let head = gtk::Box::builder().margin_start(8).build();
        head.append(&self.title);
        for (icon, name, step) in [("go-previous-symbolic", "Month before", -1), ("go-next-symbolic", "Month after", 1)]
        {
            let button = gtk::Button::builder().icon_name(icon).tooltip_text(name).css_classes(["flat"]).build();
            let weak = Rc::downgrade(w);
            button.set_width_request(28);
            button.connect_clicked(move |_| {
                let Some(w) = weak.upgrade() else { return };
                if let Ok(month) = w.mini.month.get().checked_add(step.months()) {
                    w.mini.month.set(month);
                    w.mini.fill(&w);
                }
            });
            head.append(&button);
        }
        self.root.append(&head);
        self.root.append(&self.grid);
    }

    pub fn show(&self, w: &Rc<Window>, date: Date) {
        self.month.set(date.first_of_month());
        self.fill(w);
    }

    fn fill(&self, w: &Rc<Window>) {
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        let month = self.month.get();
        self.title.set_label(&month.strftime("%B %Y").to_string());
        let first = w.prefs.borrow().first();
        let start = model::week_start(month.first_of_month(), first);
        let (today, chosen) = (w.now().date(), w.date.get());
        for column in 0..7 {
            let day = start.checked_add(column.days()).unwrap_or(start);
            let name = gtk::Label::new(Some(&words::weekday(day.weekday())[..2]));
            name.add_css_class("names");
            self.grid.attach(&name, column, 0, 1, 1);
        }
        // Always six weeks, so that nothing below it jumps.
        for n in 0..42 {
            let Ok(day) = start.checked_add(n.days()) else { continue };
            let button = gtk::Button::builder().label(day.day().to_string()).css_classes(["flat", "numbers"]).build();
            button.update_property(&[gtk::accessible::Property::Label(&words::long_date(day))]);
            for (class, on) in [
                ("outside", day.first_of_month() != month.first_of_month()),
                ("today", day == today),
                ("chosen", day == chosen),
            ] {
                if on {
                    button.add_css_class(class);
                }
            }
            let weak = Rc::downgrade(w);
            button.connect_clicked(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.go_to(day, None);
                }
            });
            self.grid.attach(&button, n % 7, n / 7 + 1, 1, 1);
        }
    }
}
