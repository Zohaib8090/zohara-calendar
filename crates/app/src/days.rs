//! Rows of days with events on lines: the whole month, and the row of whole
//! days above the hours.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use jiff::ToSpan;
use jiff::civil::{Date, DateTime};

use crate::board::{Board, Rect, line_height};
use crate::model::{self, Item};
use crate::window::Window;
use crate::{chip, peek, words};

/// What a grid of days is showing.
#[derive(Clone, Debug, Default)]
struct Shape {
    /// The first day of every row.
    rows: Vec<Date>,
    columns: usize,
    /// Room at the start of each row, for week numbers or hours.
    gutter: f64,
    /// The part of a day that its number takes.
    head: f64,
    lane: f64,
}

impl Shape {
    fn cell(&self, row: usize, column: usize, width: f64, height: f64) -> Rect {
        let (w, h) = ((width - self.gutter) / self.columns.max(1) as f64, height / self.rows.len().max(1) as f64);
        Rect::new(self.gutter + w * column as f64, h * row as f64, w, h)
    }

    /// Too narrow for both the time and the name of an event.
    fn is_narrow(&self, width: f64) -> bool {
        (width - self.gutter) / (self.columns.max(1) as f64) < self.lane * 5.0
    }

    fn day(&self, row: usize, column: usize) -> Date {
        self.rows[row].checked_add((column as i64).days()).unwrap_or(self.rows[row])
    }

    /// The day under a point, held inside the grid.
    fn at(&self, x: f64, y: f64, width: f64, height: f64) -> Option<(usize, usize)> {
        let first = self.cell(0, 0, width, height);
        if self.rows.is_empty() || first.w <= 0.0 || first.h <= 0.0 {
            return None;
        }
        let column = ((x - self.gutter) / first.w).floor().clamp(0.0, self.columns as f64 - 1.0) as usize;
        let row = (y / first.h).floor().clamp(0.0, self.rows.len() as f64 - 1.0) as usize;
        Some((row, column))
    }
}

pub struct Days {
    pub board: Board,
    shape: Rc<RefCell<Shape>>,
    items: RefCell<Vec<(gtk::Widget, Item)>>,
    drag: RefCell<Option<Drag>>,
    /// Only whole days, above the hours.
    strip: bool,
}

struct Drag {
    from: Date,
    item: Option<Item>,
    widget: Option<gtk::Widget>,
    rect: Rect,
    ghosts: Vec<gtk::Widget>,
    to: Option<Date>,
}

impl Days {
    pub fn new(strip: bool) -> Self {
        let board = Board::default();
        board.set_hexpand(true);
        board.set_vexpand(!strip);
        Days { board, shape: Rc::default(), items: RefCell::default(), drag: RefCell::default(), strip }
    }

    /// Shows `rows` of days. `month` is the month that the page is about.
    pub fn fill(
        self: &Rc<Self>,
        w: &Rc<Window>,
        rows: Vec<Date>,
        columns: usize,
        gutter: f64,
        month: Option<Date>,
        now: DateTime,
    ) {
        let focus = self.focused();
        self.drag.take();
        self.board.clear();
        self.items.take();
        let line = line_height(&self.board);
        let lane = (line + 5.0).max(20.0);
        let head = if self.strip { line + 18.0 } else { line + 10.0 };
        let shape = Shape { rows, columns, gutter, head, lane };
        *self.shape.borrow_mut() = shape.clone();

        let all = w.items.borrow().clone();
        let prefs = w.prefs.borrow().clone();
        // Ramadan and the like lie behind the days of a month, beside their
        // numbers, and take no line from the events. Only when two of them
        // meet does the second need one. Above the hours there is room.
        let (mut seasons, shown): (Vec<Item>, Vec<Item>) = all
            .iter()
            .filter(|item| !self.strip || item.is_bar())
            .cloned()
            .partition(|item| !self.strip && item.instance.background);
        // The one that began first keeps its place all the way.
        seasons.sort_by_key(|item| item.start);
        let split = |first: &Date| {
            let (mut behind, mut shown): (Vec<model::Piece>, _) = (Vec::new(), shown.clone());
            for (at, season) in seasons.iter().enumerate() {
                for mut piece in model::lanes(std::slice::from_ref(season), *first, columns) {
                    piece.item = at;
                    let days = |p: &model::Piece| p.column..p.column + p.span;
                    if behind.iter().any(|b| days(b).start < days(&piece).end && days(&piece).start < days(b).end) {
                        shown.push(season.clone());
                    } else {
                        behind.push(piece);
                    }
                }
            }
            (behind, model::lanes(&shown, *first, columns), shown)
        };
        let weeks: Vec<_> = shape.rows.iter().map(split).collect();
        if self.strip {
            let lanes = weeks.iter().flat_map(|week| &week.1).map(|p| p.lane + 1).max().unwrap_or(0);
            // With more than five, the fifth line says how many are left.
            self.board.set_height((head + lanes.min(5) as f64 * lane + 5.0) as i32);
        } else {
            self.board.set_height((shape.rows.len() as f64 * (head + 2.0 * lane + 4.0)) as i32);
        }
        // The board asks to be filled again when this would change.
        let row_height = f64::from(self.board.height()) / shape.rows.len().max(1) as f64;
        let fits = if self.strip { 5 } else { (((row_height - head - 3.0) / lane).floor() as usize).max(1) };

        let narrow = shape.is_narrow(f64::from(self.board.width()));
        for (row, first) in shape.rows.iter().enumerate() {
            if month.is_some() && gutter > 0.0 {
                let number = gtk::Label::new(Some(&model::week_number(*first).to_string()));
                number.add_css_class("hour");
                number.set_yalign(0.0);
                number.set_margin_top(5);
                number.set_tooltip_text(Some(&format!("Week {}", model::week_number(*first))));
                let shape = shape.clone();
                self.board.put(&number, move |w, h| {
                    let cell = shape.cell(row, 0, w, h);
                    Rect::new(0.0, cell.y, shape.gutter, cell.h)
                });
            }
            let (behind, pieces, shown) = &weeks[row];
            for piece in behind {
                self.put_season(w, &shape, row, piece, &seasons[piece.item], now);
            }
            let limits: Vec<usize> = (0..columns)
                .map(|column| if model::hidden(pieces, column, fits) > 0 { fits - 1 } else { fits })
                .collect();
            for column in 0..columns {
                let day = shape.day(row, column);
                self.put_number(w, &shape, (row, column), day, month, now.date());
                if prefs.hijri && !self.strip {
                    let named = behind.iter().any(|piece| piece.column == column);
                    self.put_hijri(&shape, (row, column), day, w.hijri_adjust(), named);
                }
            }
            let fit = |p: &&model::Piece| (p.column..p.column + p.span).all(|column| p.lane < limits[column]);
            for piece in pieces.iter().filter(fit) {
                let item = &shown[piece.item];
                let widget = chip::line(w, item, (piece.from_before, piece.goes_on), narrow, now);
                let (shape, piece) = (shape.clone(), piece.clone());
                self.board.put(&widget, move |w, h| {
                    let cell = shape.cell(row, piece.column, w, h);
                    let (left, right) =
                        (if piece.from_before { 0.0 } else { 3.0 }, if piece.goes_on { 0.0 } else { 3.0 });
                    let y = cell.y + shape.head + piece.lane as f64 * shape.lane;
                    Rect::new(cell.x + left, y, cell.w * piece.span as f64 - left - right, shape.lane - 2.0)
                });
                self.items.borrow_mut().push((widget.upcast(), item.clone()));
            }
            for (column, limit) in limits.iter().enumerate() {
                let covers = |p: &&model::Piece| (p.column..p.column + p.span).contains(&column);
                let left = pieces.iter().filter(covers).filter(|p| !fit(p)).count();
                if left > 0 {
                    self.put_more(w, &shape, (row, column), *limit, left);
                }
            }
        }

        let paint = shape.clone();
        let strip = self.strip;
        self.board.set_paint(move |pen, width, height| {
            for row in 0..paint.rows.len() {
                for column in 0..paint.columns {
                    let cell = paint.cell(row, column, width, height);
                    let day = paint.day(row, column);
                    if month.is_some_and(|month| month.first_of_month() != day.first_of_month()) {
                        pen.fill(cell, 0.025);
                    }
                    if column > 0 || paint.gutter > 0.0 {
                        let top = if strip { paint.head } else { 0.0 };
                        pen.fill(Rect::new(cell.x, cell.y + top, 1.0, cell.h - top), 0.1);
                    }
                }
                if row > 0 {
                    pen.fill(Rect::new(0.0, paint.cell(row, 0, width, height).y, width, 1.0), 0.1);
                }
            }
        });
        if let Some((id, occurrence)) = focus {
            let items = self.items.borrow();
            let same = items.iter().find(|(_, i)| i.instance.id == id && i.instance.occurrence == occurrence);
            if let Some((widget, _)) = same {
                widget.grab_focus();
            }
        }
    }

    /// The event that has the keyboard, so that it keeps it.
    fn focused(&self) -> Option<(String, String)> {
        let items = self.items.borrow();
        let (_, item) = items.iter().find(|(widget, _)| widget.has_focus())?;
        Some((item.instance.id.clone(), item.instance.occurrence.clone()))
    }

    fn put_number(
        &self,
        w: &Rc<Window>,
        shape: &Shape,
        (row, column): (usize, usize),
        day: Date,
        month: Option<Date>,
        today: Date,
    ) {
        let text = if self.strip {
            day.strftime("%a %-d").to_string()
        } else if day.day() == 1 {
            day.strftime("%-d %b").to_string()
        } else {
            day.day().to_string()
        };
        let number = gtk::Button::builder().label(text).css_classes(["flat", "numbers", "daynumber"]).build();
        number.update_property(&[gtk::accessible::Property::Label(&words::long_date(day))]);
        number.set_tooltip_text(Some("Open this day"));
        number.set_halign(gtk::Align::Start);
        number.set_valign(gtk::Align::Start);
        if self.strip {
            number.add_css_class("dayhead");
        }
        if month.is_some_and(|month| month.first_of_month() != day.first_of_month()) {
            number.add_css_class("outside");
        }
        if day == today {
            number.add_css_class("today");
        }
        if day == w.date.get() && w.keyboard.get() {
            number.add_css_class("chosen");
        }
        let weak = Rc::downgrade(w);
        number.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.go_to(day, Some(crate::prefs::View::Day));
            }
        });
        let shape = shape.clone();
        let strip = self.strip;
        self.board.put(&number, move |w, h| {
            let cell = shape.cell(row, column, w, h);
            if strip {
                Rect::new(cell.x + 4.0, cell.y + 5.0, cell.w - 8.0, shape.head - 9.0)
            } else {
                Rect::new(cell.x + 3.0, cell.y + 3.0, cell.w - 6.0, shape.head - 6.0)
            }
        });
    }

    /// A light band over the numbers of its days, and a hint of its colour
    /// down to the bottom of them.
    fn put_season(&self, w: &Rc<Window>, shape: &Shape, row: usize, piece: &model::Piece, item: &Item, now: DateTime) {
        let (column, span) = (piece.column, piece.span);
        let color = crate::colors::class(&item.instance.color);
        let shade = gtk::Box::builder().css_classes(["season-days", &color]).can_target(false).build();
        let whole = shape.clone();
        self.board.put(&shade, move |w, h| {
            let cell = whole.cell(row, column, w, h);
            Rect::new(cell.x, cell.y, cell.w * span as f64, cell.h)
        });
        let band = chip::season(w, item, now);
        let whole = shape.clone();
        self.board.put(&band, move |w, h| {
            let cell = whole.cell(row, column, w, h);
            Rect::new(cell.x, cell.y, cell.w * span as f64, whole.head)
        });
        self.items.borrow_mut().push((band.upcast(), item.clone()));
        // The name stands in its first day of the week, after the number.
        let name = chip::label(chip::name(item), "season-name");
        name.set_can_target(false);
        let line = shape.head - 10.0;
        let left = if shape.day(row, column).day() == 1 { line * 3.2 } else { line * 2.0 };
        let right = if w.prefs.borrow().hijri { line * 1.8 } else { 4.0 };
        let whole = shape.clone();
        self.board.put(&name, move |w, h| {
            let cell = whole.cell(row, column, w, h);
            Rect::new(cell.x + left, cell.y + 3.0, (cell.w - left - right).max(1.0), whole.head - 6.0)
        });
    }

    fn put_hijri(&self, shape: &Shape, (row, column): (usize, usize), day: Date, adjust: i8, short: bool) {
        let Some(hijri) = zohara_calendar_client::core::hijri::HijriDate::of(day, adjust) else { return };
        let first = !short && (hijri.day == 1 || (row == 0 && column == 0));
        let text = if first { format!("{} {}", hijri.day, hijri.month_name()) } else { hijri.day.to_string() };
        let label = chip::label(&text, "hour");
        label.set_xalign(1.0);
        label.set_can_target(false);
        let shape = shape.clone();
        self.board.put(&label, move |w, h| {
            let cell = shape.cell(row, column, w, h);
            // The day's own number goes first when there is little room.
            let left = 52.0;
            Rect::new(cell.x + left, cell.y + 3.0, cell.w - left - 6.0, shape.head - 6.0)
        });
    }

    fn put_more(&self, w: &Rc<Window>, shape: &Shape, (row, column): (usize, usize), lane: usize, left: usize) {
        let more = gtk::Button::builder().css_classes(["flat", "more"]).build();
        more.set_child(Some(&chip::label(&format!("{left} more"), "count")));
        let day = shape.day(row, column);
        more.set_tooltip_text(Some(&format!("Everything on {}", words::long_date(day))));
        let weak = Rc::downgrade(w);
        more.connect_clicked(move |more| {
            if let (Some(w), Some((board, rect))) = (weak.upgrade(), chip::place_of(more.upcast_ref())) {
                peek::whole_day(&w, &board, rect, day);
            }
        });
        let shape = shape.clone();
        self.board.put(&more, move |w, h| {
            let cell = shape.cell(row, column, w, h);
            let y = cell.y + shape.head + lane as f64 * shape.lane;
            Rect::new(cell.x + 3.0, y, cell.w - 6.0, shape.lane - 2.0)
        });
    }

    fn hit(&self, x: f64, y: f64) -> Option<(gtk::Widget, Item)> {
        let mut widget = self.board.pick(x, y, gtk::PickFlags::DEFAULT)?;
        while widget.parent().as_ref() != Some(self.board.upcast_ref()) {
            widget = widget.parent()?;
        }
        self.items.borrow().iter().find(|(other, _)| *other == widget).cloned()
    }

    fn size(&self) -> (f64, f64) {
        (f64::from(self.board.width()), f64::from(self.board.height()))
    }

    /// The pointer: a click opens or adds, a drag moves or marks days.
    pub fn connect(self: &Rc<Self>, w: &Rc<Window>) {
        let gesture = gtk::GestureDrag::builder().button(gdk::BUTTON_PRIMARY).build();
        gesture.connect_drag_begin(glib::clone!(
            #[strong(rename_to = days)]
            self,
            move |gesture, x, y| {
                let shape = days.shape.borrow().clone();
                let (width, height) = days.size();
                let hit = days.hit(x, y);
                // The numbers and "more" look after themselves.
                let button = days.board.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|widget| {
                    widget.is::<gtk::Button>() || widget.ancestor(gtk::Button::static_type()).is_some()
                });
                let Some((row, column)) = shape.at(x, y, width, height).filter(|_| !button && x >= shape.gutter) else {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                };
                let cell = shape.cell(row, column, width, height);
                let (widget, item) = hit.unzip();
                let from = shape.day(row, column);
                *days.drag.borrow_mut() = Some(Drag { from, item, widget, rect: cell, ghosts: Vec::new(), to: None });
            }
        ));
        gesture.connect_drag_update(glib::clone!(
            #[strong(rename_to = days)]
            self,
            move |gesture, dx, dy| {
                let mut drag = days.drag.borrow_mut();
                let (Some(drag), Some((x, y))) = (drag.as_mut(), gesture.start_point()) else { return };
                let fixed = drag.item.as_ref().is_some_and(|item| item.instance.read_only);
                if fixed || drag.to.is_none() && dx.hypot(dy) < 6.0 || crate::hours::is_touch(gesture) {
                    return;
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let shape = days.shape.borrow().clone();
                let (width, height) = days.size();
                let Some((row, column)) = shape.at(x + dx, y + dy, width, height) else { return };
                let day = shape.day(row, column);
                if drag.to == Some(day) {
                    return;
                }
                drag.to = Some(day);
                for ghost in drag.ghosts.drain(..) {
                    days.board.take(&ghost);
                }
                let (first, last) = match &drag.item {
                    Some(item) => {
                        let moved = drag.from.until(day).unwrap_or_default();
                        let shift = |date: Date| date.checked_add(moved).unwrap_or(date);
                        (shift(item.first_day()), shift(if item.is_bar() { item.last_day() } else { item.first_day() }))
                    }
                    None => (drag.from.min(day), drag.from.max(day)),
                };
                if let Some(widget) = &drag.widget {
                    widget.add_css_class("moving");
                }
                drag.ghosts = days.mark(&shape, first, last, drag.item.as_ref().map(chip::name).unwrap_or_default());
            }
        ));
        let weak = Rc::downgrade(w);
        gesture.connect_drag_end(glib::clone!(
            #[strong(rename_to = days)]
            self,
            move |_, _, _| {
                let Some(drag) = days.drag.take() else { return };
                for ghost in &drag.ghosts {
                    days.board.take(ghost);
                }
                if let Some(widget) = &drag.widget {
                    widget.remove_css_class("moving");
                }
                let Some(w) = weak.upgrade() else { return };
                match (drag.item, drag.to) {
                    (Some(item), None) => {
                        if let Some((board, rect)) = drag.widget.as_ref().and_then(chip::place_of) {
                            // On the day that was clicked, not at the start of a long bar.
                            let (left, right) = (rect.x.max(drag.rect.x), rect.x + rect.w);
                            let w_here = (right.min(drag.rect.x + drag.rect.w) - left).max(1.0);
                            let rect = Rect { x: left, w: w_here, ..rect };
                            peek::details(&w, &board, rect, &item);
                        }
                    }
                    (Some(item), Some(to)) => {
                        let days = drag.from.until(to).map(|span| span.get_days()).unwrap_or(0);
                        if days != 0 {
                            w.shift(&item, i64::from(days) * 1440, 0);
                        }
                    }
                    (None, to) => {
                        let to = to.unwrap_or(drag.from);
                        let (first, last) = (drag.from.min(to), drag.from.max(to));
                        w.date.set(drag.from);
                        // One day in the month gets a time; more, or a click
                        // above the hours, are whole days.
                        let whole = days.strip || first != last;
                        peek::add(&w, &days.board, drag.rect, peek::Start::days(&w, first, last, whole));
                    }
                }
            }
        ));
        gesture.connect_cancel(glib::clone!(
            #[strong(rename_to = days)]
            self,
            move |_, _| {
                for ghost in days.drag.take().map(|drag| drag.ghosts).unwrap_or_default() {
                    days.board.take(&ghost);
                }
            }
        ));
        self.board.add_controller(gesture);

        let weak = Rc::downgrade(w);
        let shape = self.shape.clone();
        let fits = std::cell::Cell::new((0, false));
        self.board.connect_resized(move |width, height| {
            let shape = shape.borrow().clone();
            let now = ((height / shape.rows.len().max(1) as f64 - shape.head - 3.0) / shape.lane.max(1.0)) as i64;
            let now = (now, shape.is_narrow(width));
            if fits.replace(now) != now
                && let Some(w) = weak.upgrade()
            {
                w.redraw();
            }
        });
    }

    /// A shape over the days from `first` to `last`, one piece to a row.
    fn mark(&self, shape: &Shape, first: Date, last: Date, title: &str) -> Vec<gtk::Widget> {
        let mut ghosts = Vec::new();
        for row in 0..shape.rows.len() {
            let inside = |column: &usize| (first..=last).contains(&shape.day(row, *column));
            let Some(from) = (0..shape.columns).find(inside) else { continue };
            let to = (0..shape.columns).rfind(inside).unwrap_or(from);
            let ghost = gtk::Box::builder().css_classes(["ghost"]).can_target(false).build();
            ghost.append(&chip::label(if ghosts.is_empty() { title } else { "" }, "name"));
            let (shape, whole) = (shape.clone(), title.is_empty());
            self.board.put(&ghost, move |w, h| {
                let (a, b) = (shape.cell(row, from, w, h), shape.cell(row, to, w, h));
                let y = a.y + shape.head;
                let height = if whole { a.h - shape.head - 3.0 } else { shape.lane };
                Rect::new(a.x + 3.0, y, b.x + b.w - a.x - 6.0, height)
            });
            ghosts.push(ghost.upcast());
        }
        ghosts
    }

    /// Where a day is, for a form that belongs to it.
    pub fn rect_of(&self, day: Date) -> Option<Rect> {
        let shape = self.shape.borrow();
        let (width, height) = self.size();
        (0..shape.rows.len())
            .flat_map(|row| (0..shape.columns).map(move |column| (row, column)))
            .find(|(row, column)| shape.day(*row, *column) == day)
            .map(|(row, column)| shape.cell(row, column, width, height))
    }
}
