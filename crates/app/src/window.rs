//! The window: what it shows, and everything that can be done in it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use zohara_calendar_client::{CalendarInfo, Changes, Error, Event, Region, Settings, moment};

use crate::agenda::Agenda;
use crate::board::Rect;
use crate::days::Days;
use crate::hours::Hours;
use crate::mini::Mini;
use crate::model::{self, Item};
use crate::prefs::{Prefs, View};
use crate::service::{Service, message};
use crate::{chip, colors, dialogs, peek, settings, words};

pub struct Window {
    pub window: adw::ApplicationWindow,
    pub service: Service,
    pub prefs: RefCell<Prefs>,
    pub calendars: RefCell<Vec<CalendarInfo>>,
    /// The country, and how its Hijri months begin.
    pub region: RefCell<Region>,
    pub items: RefCell<Rc<Vec<Item>>>,
    /// The day that everything is about.
    pub date: Cell<Date>,
    /// The day was chosen with the keyboard, so it has to be seen.
    pub keyboard: Cell<bool>,
    pub agenda: Agenda,
    pub mini: Mini,
    month: Rc<Days>,
    hours: Rc<Hours>,
    names: gtk::Box,
    stack: gtk::Stack,
    split: adw::OverlaySplitView,
    title: gtk::Label,
    subtitle: gtk::Label,
    list: gtk::Box,
    toasts: adw::ToastOverlay,
    toast: RefCell<Option<adw::Toast>>,
    search: gtk::SearchEntry,
    search_bar: gtk::SearchBar,
    warning: adw::Banner,
    /// Fetches from the connected accounts. Not there without one.
    refresh: gtk::Button,
    /// Only the newest load may fill the page.
    load: Cell<u64>,
    undo: RefCell<Vec<(u64, String)>>,
    redo: RefCell<Vec<(u64, String)>>,
    last_look: Cell<DateTime>,
}

const REFRESH: &str = "Refresh from your accounts (F5)";

/// Something to do in the window.
pub type Act = Box<dyn Fn(&Rc<Window>)>;

pub fn margins(widget: &impl IsA<gtk::Widget>, size: i32) {
    widget.set_margin_top(size);
    widget.set_margin_bottom(size);
    widget.set_margin_start(size);
    widget.set_margin_end(size);
}

/// How far a change to a repeating event goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Any,
    /// The rule itself changes, so it cannot be for one day.
    Rule,
    /// Only the whole event can do this.
    All,
}

fn icon_button(icon: &str, name: &str, action: &str) -> gtk::Button {
    let button = gtk::Button::builder().icon_name(icon).tooltip_text(name).action_name(action).build();
    button.add_css_class("flat");
    button.update_property(&[gtk::accessible::Property::Label(name.split(" (").next().unwrap_or(name))]);
    button
}

/// How much larger than usual the system's font is.
fn text_scale() -> f64 {
    let font = gtk::Settings::default().and_then(|settings| settings.gtk_font_name());
    let size = font.map(|font| gtk::pango::FontDescription::from_string(&font)).filter(|font| !font.is_size_absolute());
    let points = size.map_or(11.0, |font| f64::from(font.size()) / f64::from(gtk::pango::SCALE));
    (points / 11.0).clamp(1.0, 3.0)
}

fn view_switch() -> gtk::Box {
    let switch = gtk::Box::builder().css_classes(["z-switch"]).valign(gtk::Align::Center).build();
    for (n, view) in View::ALL.into_iter().enumerate() {
        let button = gtk::ToggleButton::builder().label(view.title()).build();
        button.set_action_name(Some("win.view"));
        button.set_action_target_value(Some(&view.name().to_variant()));
        button.set_tooltip_text(Some(&format!("{} ({})", view.title(), n + 1)));
        switch.append(&button);
    }
    switch
}

impl Window {
    pub fn new(app: &adw::Application, service: Service, calendars: Vec<CalendarInfo>) -> Rc<Self> {
        let prefs = Prefs::load();
        let zone = TimeZone::system();
        let now = zone.to_datetime(Timestamp::now());
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Calendar")
            .default_width(prefs.width.max(530))
            .default_height(prefs.height.max(400))
            .maximized(prefs.maximized)
            .width_request(530)
            .height_request(400)
            .build();

        let w = Rc::new(Window {
            window,
            service,
            calendars: RefCell::new(calendars),
            region: RefCell::default(),
            items: RefCell::default(),
            date: Cell::new(now.date()),
            keyboard: Cell::new(false),
            agenda: Agenda::new(),
            mini: Mini::new(now.date()),
            month: Rc::new(Days::new(false)),
            hours: Rc::new(Hours::new()),
            names: gtk::Box::builder().homogeneous(true).css_classes(["daynames"]).build(),
            stack: gtk::Stack::builder().vexpand(true).hexpand(true).build(),
            split: adw::OverlaySplitView::builder().min_sidebar_width(250.0).max_sidebar_width(250.0).build(),
            title: gtk::Label::builder().css_classes(["z-heading"]).build(),
            subtitle: gtk::Label::builder().css_classes(["z-dim"]).visible(false).build(),
            list: gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["calendars"]).build(),
            toasts: adw::ToastOverlay::new(),
            toast: RefCell::default(),
            search: gtk::SearchEntry::builder().placeholder_text("Search events").hexpand(true).build(),
            search_bar: gtk::SearchBar::new(),
            warning: adw::Banner::new("There is more here than can be shown."),
            refresh: icon_button("view-refresh-symbolic", REFRESH, "win.refresh"),
            load: Cell::new(0),
            undo: RefCell::default(),
            redo: RefCell::default(),
            last_look: Cell::new(now),
            prefs: RefCell::new(prefs),
        });
        w.build();
        w.actions(app);
        w.month.connect(&w);
        w.hours.connect(&w);
        w.mini.connect(&w);
        w.follow();
        w.window.set_content(Some(&w.toasts));
        w.list_calendars();
        w.go_to(now.date(), None);
        w.learn_region();
        w
    }

    /// Asks where we are, and shows the page again if that changes it.
    fn learn_region(self: &Rc<Self>) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            // Older versions kept the sighting of the moon here.
            let old = std::mem::take(&mut w.prefs.borrow_mut().hijri_adjust);
            if old != 0 {
                let changes = Settings { moon: Some((-old).to_string()), ..Settings::default() };
                if w.service.manage(|api| async move { api.change_settings(&changes).await }).await.is_ok() {
                    w.prefs.borrow().save();
                }
            }
            w.refresh_region().await;
            w.redraw();
        });
    }

    async fn refresh_region(&self) {
        if let Ok(region) = self.service.manage(|api| async move { api.region().await }).await {
            self.region.replace(region);
        }
    }

    /// Days to add to the calculated Hijri date here.
    pub fn hijri_adjust(&self) -> i8 {
        -(self.region.borrow().moon.clamp(-2, 2) as i8)
    }

    /// The calendars that events can be put into.
    pub fn own_calendars(&self) -> Vec<CalendarInfo> {
        self.calendars.borrow().iter().filter(|calendar| !calendar.read_only).cloned().collect()
    }

    fn build(self: &Rc<Self>) {
        // The page.
        let month = gtk::Box::new(gtk::Orientation::Vertical, 0);
        month.append(&self.names);
        month.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        month.append(&self.month.board);
        self.stack.add_named(&month, Some("month"));
        self.stack.add_named(&self.hours.root, Some("hours"));
        self.stack.add_named(&self.agenda.root, Some("list"));

        let head = adw::HeaderBar::new();
        head.set_title_widget(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        let sidebar = icon_button("sidebar-show-symbolic", "Sidebar (F9)", "win.sidebar");
        head.pack_start(&sidebar);
        let today = gtk::Button::builder().label("Today").action_name("win.today").tooltip_text("Today (T)").build();
        head.pack_start(&today);
        head.pack_start(&icon_button("go-previous-symbolic", "Before (Page Up)", "win.previous"));
        head.pack_start(&icon_button("go-next-symbolic", "After (Page Down)", "win.next"));
        let titles = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        self.title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        self.subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
        titles.append(&self.title);
        titles.append(&self.subtitle);
        titles.set_margin_start(6);
        head.pack_start(&titles);

        let menu = gio::Menu::new();
        let section = |entries: &[(&str, &str)]| {
            let section = gio::Menu::new();
            for (name, action) in entries {
                section.append(Some(name), Some(action));
            }
            menu.append_section(None, &section);
        };
        section(&[("Undo", "win.undo"), ("Redo", "win.redo"), ("Deleted events…", "win.deleted")]);
        section(&[("Import a file…", "win.import"), ("Save a calendar as a file…", "win.export")]);
        section(&[("Go to a date…", "win.go"), ("Settings", "win.settings"), ("Keyboard shortcuts", "win.keys")]);
        section(&[("About Calendar", "win.about")]);
        let more = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).primary(true).build();
        more.set_tooltip_text(Some("Menu (F10)"));
        head.pack_end(&more);
        let find = gtk::ToggleButton::builder().icon_name("system-search-symbolic").css_classes(["flat"]).build();
        find.set_tooltip_text(Some("Search (Ctrl+F)"));
        find.bind_property("active", &self.search_bar, "search-mode-enabled").bidirectional().sync_create().build();
        head.pack_end(&find);
        head.pack_end(&self.refresh);
        let switch = view_switch();
        head.pack_end(&switch);
        let add = icon_button("list-add-symbolic", "New event (N)", "win.new");
        add.set_visible(false);
        head.pack_end(&add);

        self.search_bar.set_child(Some(&adw::Clamp::builder().child(&self.search).maximum_size(480).build()));
        self.search_bar.connect_entry(&self.search);
        self.warning.set_button_label(None);

        let content = adw::ToolbarView::builder().content(&self.stack).build();
        content.add_top_bar(&head);
        content.add_top_bar(&self.search_bar);
        content.add_top_bar(&self.warning);
        let below = gtk::Box::builder().halign(gtk::Align::Center).margin_top(6).margin_bottom(6).build();
        below.append(&view_switch());
        content.add_bottom_bar(&below);
        content.set_reveal_bottom_bars(false);

        // The sidebar.
        let side = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        margins(&side, 10);
        side.set_margin_top(4);
        let new = gtk::Button::builder().css_classes(["z-main"]).action_name("win.new").build();
        new.set_child(Some(&adw::ButtonContent::builder().icon_name("list-add-symbolic").label("New event").build()));
        new.set_tooltip_text(Some("New event (N)"));
        side.append(&new);
        side.append(&self.mini.root);
        let heading = gtk::Box::builder().margin_start(8).margin_top(4).build();
        let label = chip::label("Calendars", "z-section");
        label.set_hexpand(true);
        heading.append(&label);
        let plus = icon_button("list-add-symbolic", "New calendar", "win.new-calendar");
        heading.append(&plus);
        let calendars = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
        calendars.append(&heading);
        calendars.append(&self.list);
        side.append(&calendars);
        let scroll = gtk::ScrolledWindow::builder().child(&side).hscrollbar_policy(gtk::PolicyType::Never).build();
        let side_view = adw::ToolbarView::builder().content(&scroll).css_classes(["z-sidebar"]).build();
        let side_head = adw::HeaderBar::builder().show_end_title_buttons(false).build();
        side_head.set_title_widget(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        let name = gtk::Label::builder().label("Calendar").css_classes(["z-heading"]).margin_start(8).build();
        side_head.pack_start(&name);
        side_view.add_top_bar(&side_head);

        self.split.set_sidebar(Some(&side_view));
        self.split.set_content(Some(&content));
        self.split.set_show_sidebar(self.prefs.borrow().sidebar);
        self.toasts.set_child(Some(&self.split));

        // Narrow windows: the sidebar lies over the page, the views go below.
        let narrow = |width: f64| {
            let (width, unit) = (width * text_scale(), adw::LengthUnit::Sp);
            adw::Breakpoint::new(adw::BreakpointCondition::new_length(
                adw::BreakpointConditionLengthType::MaxWidth,
                width,
                unit,
            ))
        };
        let medium = narrow(860.0);
        medium.add_setter(&self.split, "collapsed", Some(&true.to_value()));
        medium.add_setter(&add, "visible", Some(&true.to_value()));
        self.window.add_breakpoint(medium);
        let small = narrow(660.0);
        small.add_setter(&self.split, "collapsed", Some(&true.to_value()));
        small.add_setter(&add, "visible", Some(&true.to_value()));
        small.add_setter(&today, "visible", Some(&false.to_value()));
        small.add_setter(&switch, "visible", Some(&false.to_value()));
        small.add_setter(&content, "reveal-bottom-bars", Some(&true.to_value()));
        small.add_setter(&self.subtitle, "opacity", Some(&0.0.to_value()));
        self.window.add_breakpoint(small);

        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(w) = weak.upgrade() {
                w.look_up();
            }
        });
        let weak = Rc::downgrade(self);
        self.search_bar.connect_search_mode_enabled_notify(move |bar| {
            let Some(w) = weak.upgrade() else { return };
            if !bar.is_search_mode() {
                w.reload();
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |window| {
            if let Some(w) = weak.upgrade() {
                let mut prefs = w.prefs.borrow_mut();
                prefs.maximized = window.is_maximized();
                if !prefs.maximized {
                    (prefs.width, prefs.height) = (window.width(), window.height());
                }
                prefs.sidebar = w.split.shows_sidebar() || w.split.is_collapsed();
                prefs.save();
            }
            glib::Propagation::Proceed
        });
    }

    fn actions(self: &Rc<Self>, app: &adw::Application) {
        let act = |name: &str, keys: &[&str], act: fn(&Rc<Window>)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(w) = weak.upgrade() {
                    act(&w);
                }
            });
            self.window.add_action(&action);
            app.set_accels_for_action(&format!("win.{name}"), keys);
        };
        act("today", &["<Control>t"], |w| w.go_to(w.now().date(), None));
        act("previous", &["Page_Up", "<Alt>Left"], |w| w.step(-1));
        act("next", &["Page_Down", "<Alt>Right"], |w| w.step(1));
        act("new", &["<Control>n"], |w| w.new_event());
        act("undo", &["<Control>z"], |w| w.take_back(false));
        act("redo", &["<Control><Shift>z", "<Control>y"], |w| w.take_back(true));
        act("refresh", &["F5", "<Control>r"], |w| w.fetch());
        act("search", &["<Control>f"], |w| w.find());
        act("sidebar", &["F9"], |w| w.split.set_show_sidebar(!w.split.shows_sidebar()));
        act("go", &["<Control>g"], dialogs::go_to);
        act("new-calendar", &[], |w| dialogs::calendar(w, None));
        act("import", &["<Control>o"], dialogs::choose_file);
        act("export", &[], |w| dialogs::export(w, None));
        act("deleted", &[], dialogs::deleted);
        act("settings", &["<Control>comma"], settings::open);
        act("keys", &["<Control>question"], dialogs::keys);
        act("about", &[], dialogs::about);
        act("close", &["<Control>w", "<Control>q"], |w| w.window.close());

        let start = self.prefs.borrow().view.name().to_variant();
        let view = gio::SimpleAction::new_stateful("view", Some(glib::VariantTy::STRING), &start);
        let weak = Rc::downgrade(self);
        view.connect_activate(move |_, to| {
            let view = to.and_then(|to| to.get::<String>()).and_then(|name| View::named(&name));
            if let (Some(w), Some(view)) = (weak.upgrade(), view) {
                w.go_to(w.date.get(), Some(view));
            }
        });
        self.window.add_action(&view);
        for (n, view) in View::ALL.into_iter().enumerate() {
            app.set_accels_for_action(&format!("win.view::{}", view.name()), &[&format!("<Control>{}", n + 1)]);
        }

        // Single letters, when nobody is typing.
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, held| {
            let Some(w) = weak.upgrade() else { return glib::Propagation::Proceed };
            let busy = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK;
            if held.intersects(busy) || w.window.visible_dialog().is_some() {
                return glib::Propagation::Proceed;
            }
            w.key(key)
        });
        self.window.add_controller(keys);
    }

    fn key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        let date = self.date.get();
        let by = |days: i32| date.checked_add(days.days()).unwrap_or(date);
        let month = self.view() == View::Month;
        let chosen = match key {
            gdk::Key::Left => by(-1),
            gdk::Key::Right => by(1),
            gdk::Key::Up if month => by(-7),
            gdk::Key::Down if month => by(7),
            gdk::Key::Home if month => date.first_of_month(),
            gdk::Key::End if month => date.last_of_month(),
            _ => {
                match key.to_lower() {
                    gdk::Key::t => self.go_to(self.now().date(), None),
                    gdk::Key::n => self.new_event(),
                    gdk::Key::Return | gdk::Key::KP_Enter if month => self.new_event(),
                    gdk::Key::slash => self.find(),
                    gdk::Key::question => dialogs::keys(self),
                    gdk::Key::_1 | gdk::Key::d => self.go_to(date, Some(View::Day)),
                    gdk::Key::_2 | gdk::Key::w => self.go_to(date, Some(View::Week)),
                    gdk::Key::_3 | gdk::Key::m => self.go_to(date, Some(View::Month)),
                    gdk::Key::_4 | gdk::Key::a => self.go_to(date, Some(View::Agenda)),
                    _ => return glib::Propagation::Proceed,
                }
                return glib::Propagation::Stop;
            }
        };
        self.go_to(chosen, None);
        self.keyboard.set(true);
        self.redraw();
        glib::Propagation::Stop
    }

    /// Hears of changes, by anyone, and keeps the time.
    fn follow(self: &Rc<Self>) {
        let mut changes = self.service.changes();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while changes.recv().await.is_some() {
                // An import says it many times over; one look is enough.
                glib::timeout_future(std::time::Duration::from_millis(60)).await;
                while changes.try_recv().is_ok() {}
                let Some(w) = weak.upgrade() else { return };
                w.refresh_calendars().await;
                w.refresh_region().await;
                w.reload();
            }
        });
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(5, move || {
            let Some(w) = weak.upgrade() else { return glib::ControlFlow::Break };
            let (now, last) = (w.now(), w.last_look.get());
            if (now.date(), now.hour(), now.minute()) != (last.date(), last.hour(), last.minute()) {
                w.last_look.set(now);
                if now.date() != last.date() {
                    // Past midnight: whoever was looking at today still is.
                    if w.date.get() == last.date() {
                        w.date.set(now.date());
                    }
                    w.reload();
                } else if !w.is_searching() {
                    w.redraw();
                }
            }
            glib::ControlFlow::Continue
        });
    }

    pub fn zone(&self) -> TimeZone {
        TimeZone::system()
    }

    pub fn now(&self) -> DateTime {
        self.zone().to_datetime(Timestamp::now())
    }

    pub fn view(&self) -> View {
        self.prefs.borrow().view
    }

    fn is_searching(&self) -> bool {
        self.search_bar.is_search_mode() && !self.search.text().trim().is_empty()
    }

    /// A wall time here, as the API writes it.
    pub fn moment(&self, at: DateTime, all_day: bool) -> String {
        use zohara_calendar_client::core::{When, Zone};
        moment::write(&match self.zone().iana_name().and_then(Zone::named) {
            _ if all_day => When::Date(at.date()),
            Some(zone) => When::Zoned(at, zone),
            None => When::Floating(at),
        })
    }

    pub fn go_to(self: &Rc<Self>, date: Date, view: Option<View>) {
        let date = date.clamp(Date::constant(1, 1, 1), Date::constant(9989, 12, 31));
        self.date.set(date);
        self.keyboard.set(false);
        if let Some(view) = view {
            self.prefs.borrow_mut().view = view;
            self.agenda.days.set(crate::agenda::STEP);
        }
        if let Some(action) = self.window.lookup_action("view").and_downcast::<gio::SimpleAction>() {
            action.set_state(&self.view().name().to_variant());
        }
        if self.search_bar.is_search_mode() {
            self.search.set_text("");
            self.search_bar.set_search_mode(false);
        }
        self.reload();
    }

    fn step(self: &Rc<Self>, by: i32) {
        let date = self.date.get();
        let to = match self.view() {
            View::Day => date.checked_add(by.days()),
            View::Week => date.checked_add((7 * by).days()),
            View::Month => date.checked_add(by.months()),
            View::Agenda => date.checked_add((7 * by).days()),
        };
        self.go_to(to.unwrap_or(date), None);
    }

    /// The first day on the page, and how many there are.
    fn page(&self) -> (Date, i32) {
        let (date, first) = (self.date.get(), self.prefs.borrow().first());
        match self.view() {
            View::Day => (date, 1),
            View::Week => (model::week_start(date, first), 7),
            View::Month => {
                let weeks = model::month_weeks(date, first);
                (weeks[0], weeks.len() as i32 * 7)
            }
            View::Agenda => (date, self.agenda.days.get()),
        }
    }

    /// Asks for what is on the page, and shows it.
    pub fn reload(self: &Rc<Self>) {
        if self.is_searching() {
            self.look_up();
            return;
        }
        let turn = self.load.get() + 1;
        self.load.set(turn);
        let zone = self.zone();
        let (first, days) = self.page();
        let at = |date: Date| zone.to_timestamp(model::at_minute(date, 0)).map(|at| at.as_second());
        let last = first.checked_add(days.days()).unwrap_or(first);
        let (Ok(from), Ok(to)) = (at(first), at(last)) else { return };
        let w = self.clone();
        glib::spawn_future_local(async move {
            let found = w.service.call(|api| async move { api.get_instances(from, to, &[]).await }).await;
            if w.load.get() != turn {
                return;
            }
            match found {
                Ok((instances, complete)) => {
                    let mut items: Vec<Item> = instances.into_iter().map(|i| Item::new(i, &zone)).collect();
                    items.sort_by(|a, b| (a.start, &a.instance.title).cmp(&(b.start, &b.instance.title)));
                    w.items.replace(Rc::new(items));
                    w.warning.set_revealed(!complete);
                }
                Err(error) => w.trouble(&error),
            }
            w.redraw();
        });
    }

    /// Draws the page again from what is already known.
    pub fn redraw(self: &Rc<Self>) {
        let (date, now) = (self.date.get(), self.now());
        let (first, _) = self.page();
        let prefs = self.prefs.borrow().clone();
        self.mini.show(self, date);
        if self.is_searching() {
            return;
        }
        let mut subtitle = String::new();
        let title = match prefs.view {
            View::Month => {
                let weeks = model::month_weeks(date, prefs.first());
                self.name_days(first, prefs.week_numbers);
                let gutter = if prefs.week_numbers { 30.0 } else { 0.0 };
                self.month.fill(self, weeks, 7, gutter, Some(date), now);
                self.stack.set_visible_child_name("month");
                if prefs.hijri {
                    subtitle = hijri_months(date.first_of_month(), date.last_of_month(), self.hijri_adjust());
                }
                date.strftime("%B %Y").to_string()
            }
            View::Week | View::Day => {
                let count = if prefs.view == View::Week { 7 } else { 1 };
                self.hours.fill(self, first, count, now);
                self.stack.set_visible_child_name("hours");
                let last = first.checked_add((count as i64 - 1).days()).unwrap_or(first);
                if prefs.week_numbers {
                    subtitle = format!("Week {}", model::week_number(model::week_start(date, prefs.first())));
                }
                if prefs.hijri {
                    subtitle = hijri_months(first, last, self.hijri_adjust());
                }
                match prefs.view {
                    View::Day => {
                        if prefs.hijri {
                            subtitle = words::hijri(date, self.hijri_adjust()).unwrap_or_default();
                        }
                        words::long_date(date)
                    }
                    _ if first.first_of_month() == last.first_of_month() => first.strftime("%B %Y").to_string(),
                    _ if first.year() == last.year() => {
                        format!("{} and {}", first.strftime("%B"), last.strftime("%B %Y"))
                    }
                    _ => format!("{} and {}", first.strftime("%b %Y"), last.strftime("%b %Y")),
                }
            }
            View::Agenda => {
                self.agenda.fill(self, first, now.date());
                self.stack.set_visible_child_name("list");
                if first == now.date() { "What’s coming".to_owned() } else { format!("From {}", words::date(first)) }
            }
        };
        self.title.set_width_chars(title.chars().count().min(14) as i32);
        self.title.set_label(&title);
        self.subtitle.set_label(&subtitle);
        self.subtitle.set_visible(!subtitle.is_empty());
    }

    fn name_days(&self, first: Date, numbers: bool) {
        while let Some(child) = self.names.first_child() {
            self.names.remove(&child);
        }
        self.names.set_margin_start(if numbers { 30 } else { 0 });
        for n in 0..7 {
            let day = first.checked_add(n.days()).unwrap_or(first);
            let name = chip::label(words::weekday(day.weekday()), "name");
            name.set_margin_start(9);
            name.set_hexpand(true);
            self.names.append(&name);
        }
    }

    fn look_up(self: &Rc<Self>) {
        if !self.is_searching() {
            if self.search_bar.is_search_mode() && self.title.label() == "Search" {
                self.reload();
            }
            return;
        }
        let turn = self.load.get() + 1;
        self.load.set(turn);
        let text = self.search.text().trim().to_owned();
        let (w, asked) = (self.clone(), text.clone());
        glib::spawn_future_local(async move {
            let found = w.service.call(|api| async move { api.search(&asked, 200).await }).await;
            if w.load.get() != turn {
                return;
            }
            match found {
                Ok(found) => {
                    let zone = w.zone();
                    let items: Vec<Item> = found.into_iter().map(|i| Item::new(i, &zone)).collect();
                    w.agenda.found(&w, &text, &items, w.now().date());
                    w.stack.set_visible_child_name("list");
                    w.title.set_label("Search");
                    w.subtitle.set_visible(false);
                    w.warning.set_revealed(false);
                }
                Err(error) => w.trouble(&error),
            }
        });
    }

    async fn refresh_calendars(self: &Rc<Self>) {
        match self.service.call(|api| async move { api.list_calendars().await }).await {
            Ok(calendars) => {
                if *self.calendars.borrow() != calendars {
                    self.calendars.replace(calendars);
                    self.list_calendars();
                }
            }
            Err(error) => self.trouble(&error),
        }
    }

    fn list_calendars(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.refresh.set_visible(self.calendars.borrow().iter().any(|calendar| !calendar.account.is_empty()));
        let mut account = String::new();
        for calendar in self.calendars.borrow().iter() {
            if !calendar.account.is_empty() && calendar.account != account {
                let name = chip::label(&calendar.account, "z-dim");
                name.add_css_class("account");
                name.set_tooltip_text(Some(&calendar.account));
                self.list.append(&name);
            }
            account.clone_from(&calendar.account);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            let check = gtk::CheckButton::builder().active(!calendar.hidden).hexpand(true).build();
            let name = chip::label(&calendar.name, "name");
            name.set_margin_start(4);
            check.set_child(Some(&name));
            check.add_css_class(&colors::class(&calendar.color));
            let words = if calendar.hidden { "Show" } else { "Hide" };
            check.set_tooltip_text(Some(&format!("{words} {}", calendar.name)));
            let (weak, id) = (Rc::downgrade(self), calendar.id.clone());
            check.connect_toggled(move |check| {
                let Some(w) = weak.upgrade() else { return };
                let (id, hidden) = (id.clone(), Some(!check.is_active()));
                glib::spawn_future_local(async move {
                    let changes = zohara_calendar_client::CalendarChanges { hidden, ..Default::default() };
                    let done = w.service.call(|api| async move { api.update_calendar(&id, &changes).await }).await;
                    if let Err(error) = done {
                        w.trouble(&error);
                    }
                });
            });
            row.append(&check);
            if calendar.read_only {
                self.list.append(&row);
                continue;
            }
            let edit = gtk::Button::builder().icon_name("view-more-symbolic").css_classes(["flat"]).build();
            edit.set_tooltip_text(Some(&format!("Change {}", calendar.name)));
            edit.set_valign(gtk::Align::Center);
            let (weak, calendar) = (Rc::downgrade(self), calendar.clone());
            edit.connect_clicked(move |_| {
                if let Some(w) = weak.upgrade() {
                    dialogs::calendar(&w, Some(calendar.clone()));
                }
            });
            row.append(&edit);
            self.list.append(&row);
        }
    }

    fn new_event(self: &Rc<Self>) {
        let date = self.date.get();
        let start = peek::Start::days(self, date, date, false);
        let month = self.view() == View::Month && !self.is_searching();
        match self.month.rect_of(date).filter(|_| month) {
            Some(rect) => peek::add(self, &self.month.board, rect, start),
            None => {
                let draft = crate::form::Draft::new(self, start, String::new(), String::new());
                crate::form::open(self, draft);
            }
        }
    }

    pub fn create(self: &Rc<Self>, calendar: String, event: Changes) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            w.create_now(calendar, event).await;
        });
    }

    pub async fn create_now(self: &Rc<Self>, calendar: String, event: Changes) -> bool {
        let title = event.title.clone().unwrap_or_default();
        let start = event.start.as_deref().and_then(moment::read);
        match self.service.call(|api| async move { api.create_event(&calendar, &event).await }).await {
            Ok((_, revision)) => {
                self.did(revision, &format!("Added {}", quoted(&title)));
                // Something added out of sight should come into view.
                if let Some(start) = start {
                    let day = if start.is_date() {
                        Some(start.date())
                    } else {
                        start.instant(&self.zone()).map(|at| self.zone().to_datetime(at).date())
                    };
                    let (first, days) = self.page();
                    let end = first.checked_add(days.days()).unwrap_or(first);
                    if let Some(day) = day.filter(|day| *day < first || *day >= end) {
                        self.go_to(day, None);
                    }
                }
                true
            }
            Err(error) => {
                self.trouble(&error);
                false
            }
        }
    }

    /// Saves changes to an event, first asking how far they go if it repeats.
    pub async fn update(self: &Rc<Self>, event: &Event, changes: Changes) -> bool {
        let reach = if changes.calendar.is_some() {
            Reach::All
        } else if changes.repeat.is_some() {
            Reach::Rule
        } else {
            Reach::Any
        };
        let Some(scope) = self.scope(!event.repeat.is_empty(), "Change", reach).await else { return false };
        let (id, occurrence, revision) = (event.id.clone(), event.occurrence.clone(), event.revision);
        let title = changes.title.clone().unwrap_or_else(|| event.title.clone());
        let done =
            self.service.call(|api| async move { api.update_event(&id, &occurrence, scope, revision, &changes).await });
        match done.await {
            Ok((_, revision)) => {
                self.did(revision, &format!("Changed {}", quoted(&title)));
                true
            }
            Err(error) => {
                self.trouble(&error);
                self.reload();
                false
            }
        }
    }

    /// Moves the start by some minutes and makes it longer by others.
    pub fn shift(self: &Rc<Self>, item: &Item, by: i64, longer: i64) {
        if item.instance.read_only {
            return;
        }
        let (w, event) = (self.clone(), item.instance.clone());
        // Each time stays on its own clock.
        let moved = |text: &str, minutes: i64| {
            let when = moment::read(text)?;
            let wall = when.wall().checked_add(minutes.minutes()).ok()?;
            Some(moment::write(&when.at_wall(wall)))
        };
        let (start, end) = (moved(&event.start, by), moved(&event.end, by + longer));
        glib::spawn_future_local(async move {
            let Some(scope) = w.scope(event.repeats, "Move", Reach::Any).await else { return };
            let changes = Changes { start, end, ..Changes::default() };
            let title = event.title.clone();
            let done = w.service.call(|api| async move {
                api.update_event(&event.id, &event.occurrence, scope, event.revision, &changes).await
            });
            match done.await {
                Ok((_, revision)) => w.did(revision, &format!("Moved {}", quoted(&title))),
                Err(error) => {
                    w.trouble(&error);
                    w.reload();
                }
            }
        });
    }

    pub fn delete(self: &Rc<Self>, item: &Item) {
        if item.instance.read_only {
            let calendars = self.calendars.borrow();
            let copied = calendars.iter().any(|c| c.id == item.instance.calendar && !c.account.is_empty());
            return self.tell(if copied {
                "This comes from a connected account and can only be deleted there"
            } else {
                "Holidays can be hidden, but not deleted"
            });
        }
        let (w, event) = (self.clone(), item.instance.clone());
        glib::spawn_future_local(async move {
            let Some(scope) = w.scope(event.repeats, "Delete", Reach::Any).await else { return };
            let title = event.title.clone();
            let done = w
                .service
                .call(|api| async move { api.delete_event(&event.id, &event.occurrence, scope, event.revision).await });
            match done.await {
                Ok(revision) => w.did(revision, &format!("Deleted {}", quoted(&title))),
                Err(error) => {
                    w.trouble(&error);
                    w.reload();
                }
            }
        });
    }

    /// This day, this and the following, or all. `None` is a change of mind.
    async fn scope(&self, repeats: bool, what: &str, reach: Reach) -> Option<&'static str> {
        if !repeats || reach == Reach::All {
            return Some("all");
        }
        let dialog = adw::AlertDialog::new(Some(&format!("{what} which ones?")), Some("This event repeats."));
        dialog.add_response("cancel", "Cancel");
        if reach == Reach::Any {
            dialog.add_response("this", "Only this one");
        }
        dialog.add_response("following", "This and all after it");
        dialog.add_response("all", "All of them");
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some(if reach == Reach::Any { "this" } else { "following" }));
        match dialog.choose_future(Some(&self.window)).await.as_str() {
            "this" => Some("this"),
            "following" => Some("following"),
            "all" => Some("all"),
            _ => None,
        }
    }

    /// Remembers a change so that it can be taken back, and says so.
    pub fn did(self: &Rc<Self>, revision: u64, words: &str) {
        self.undo.borrow_mut().push((revision, words.to_owned()));
        self.redo.borrow_mut().clear();
        let toast = adw::Toast::builder().title(words).use_markup(false).button_label("Undo").timeout(6).build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            let Some(w) = weak.upgrade() else { return };
            // The newest change may be another one by now.
            let known = w.undo.borrow().iter().position(|(r, _)| *r == revision);
            if let Some(at) = known {
                let this = w.undo.borrow_mut().remove(at);
                w.undo.borrow_mut().push(this);
                w.take_back(false);
            }
        });
        self.say(toast);
    }

    pub fn take_back(self: &Rc<Self>, again: bool) {
        let from = if again { &self.redo } else { &self.undo };
        let Some((revision, words)) = from.borrow_mut().pop() else {
            self.tell(if again { "Nothing to do again" } else { "Nothing to undo" });
            return;
        };
        let w = self.clone();
        glib::spawn_future_local(async move {
            match w.service.call(|api| async move { api.undo(revision).await }).await {
                Ok(revision) => {
                    let said = format!("{}: {words}", if again { "Done again" } else { "Undone" });
                    let to = if again { &w.undo } else { &w.redo };
                    to.borrow_mut().push((revision, words));
                    w.say(adw::Toast::builder().title(said).use_markup(false).timeout(3).build());
                }
                Err(error) => w.trouble(&error),
            }
        });
    }

    /// Only the newest message counts, so it takes the place of the last one.
    fn say(&self, toast: adw::Toast) {
        if let Some(last) = self.toast.replace(Some(toast.clone())) {
            last.dismiss();
        }
        self.toasts.add_toast(toast);
    }

    /// Fetches from the accounts now. Pressed again and again, the button says
    /// so and rests until it can be used again.
    fn fetch(self: &Rc<Self>) {
        let action = self.window.lookup_action("refresh").and_downcast::<gio::SimpleAction>();
        let Some(action) = action.filter(|action| action.is_enabled()) else { return };
        action.set_enabled(false);
        let w = self.clone();
        glib::spawn_future_local(async move {
            match w.service.sync(|api| async move { api.refresh().await }).await {
                Ok((0, problem)) if !problem.is_empty() => w.tell(&problem),
                // The settings show by themselves when it was fetched.
                Ok((0, _)) if w.window.visible_dialog().is_some() => {}
                Ok((0, _)) => w.tell("Up to date"),
                Ok((seconds, why)) => {
                    w.tell(&why);
                    w.refresh.set_tooltip_text(Some(&why));
                    let weak = Rc::downgrade(&w);
                    drop(w);
                    glib::timeout_future_seconds(seconds.min(60)).await;
                    if let Some(w) = weak.upgrade() {
                        w.refresh.set_tooltip_text(Some(REFRESH));
                    }
                }
                Err(error) => w.trouble(&error),
            }
            action.set_enabled(true);
        });
    }

    pub fn find(&self) {
        self.search_bar.set_search_mode(true);
        self.search.grab_focus();
    }

    pub fn tell(&self, text: &str) {
        if self.window.visible_dialog().is_some() {
            // A toast would be hidden behind the form.
            let dialog = adw::AlertDialog::new(None, Some(text));
            dialog.add_response("ok", "OK");
            dialog.present(Some(&self.window));
            return;
        }
        self.say(adw::Toast::builder().title(text).use_markup(false).timeout(5).build());
    }

    pub fn trouble(&self, error: &Error) {
        if matches!(error, Error::ZBus(_)) {
            eprintln!("zohara-calendar-app: {error}");
        }
        self.tell(&message(error));
    }

    /// Opens the event that a reminder is about.
    pub fn show_event(self: &Rc<Self>, id: String, occurrence: String) {
        let w = self.clone();
        glib::spawn_future_local(async move {
            let asked = (id.clone(), occurrence.clone());
            let event = w.service.call(|api| async move { api.get_event(&asked.0, &asked.1).await }).await;
            let event = match event {
                Ok(event) => event,
                Err(error) => return w.trouble(&error),
            };
            let zone = w.zone();
            let start = moment::read(&event.start);
            let day = start.map(|when| match when.instant(&zone) {
                Some(at) if !when.is_date() => zone.to_datetime(at).date(),
                _ => when.date(),
            });
            w.go_to(day.unwrap_or(w.date.get()), None);
            // The page has to be there before something can point at it.
            for _ in 0..40 {
                glib::timeout_future(std::time::Duration::from_millis(50)).await;
                let found = w
                    .items
                    .borrow()
                    .iter()
                    .find(|i| i.instance.id == id && i.instance.occurrence == event.occurrence)
                    .cloned();
                if let Some(item) = found {
                    let day = item.first_day();
                    let rect = match w.view() {
                        View::Month => w.month.rect_of(day).map(|rect| (w.month.board.clone(), rect)),
                        _ => Some((w.hours.head.board.clone(), Rect::new(80.0, 0.0, 1.0, 1.0))),
                    };
                    match (w.view(), rect) {
                        (View::Agenda, _) | (_, None) if event.read_only => {}
                        (View::Agenda, _) | (_, None) => crate::form::open(&w, crate::form::Draft::edit(&event)),
                        (_, Some((board, rect))) => peek::details(&w, &board, rect, &item),
                    }
                    return;
                }
            }
        });
    }
}

fn quoted(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return "the event".into();
    }
    let mut short: String = title.chars().take(40).collect();
    if short.len() < title.len() {
        short.push('…');
    }
    format!("“{short}”")
}

/// "Rajab and Shaban 1448".
fn hijri_months(first: Date, last: Date, adjust: i8) -> String {
    use zohara_calendar_client::core::hijri::HijriDate;
    let (Some(a), Some(b)) = (HijriDate::of(first, adjust), HijriDate::of(last, adjust)) else { return String::new() };
    if a.month == b.month {
        format!("{} {}", a.month_name(), a.year)
    } else if a.year == b.year {
        format!("{} and {} {}", a.month_name(), b.month_name(), b.year)
    } else {
        format!("{} {} and {} {}", a.month_name(), a.year, b.month_name(), b.year)
    }
}
