//! The calendar app of Zohara OS. It uses the public API and nothing else.

mod accounts;
mod agenda;
mod board;
mod chip;
mod colors;
mod days;
mod dialogs;
mod form;
mod hours;
mod mini;
mod model;
mod peek;
mod prefs;
mod service;
mod settings;
mod window;
mod words;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use zohara_calendar_client::{Changes, moment};

use crate::service::{Service, message};
use crate::window::Window;

type Task = Box<dyn FnOnce(&Rc<Window>)>;

#[derive(Default)]
struct Open {
    window: Option<Rc<Window>>,
    /// The first window is on its way, and these wait for it.
    waiting: Option<Vec<Task>>,
}

thread_local! {
    static OPEN: RefCell<Open> = RefCell::default();
}

fn main() -> glib::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("zohara-calendar-app {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let app = adw::Application::builder()
        .application_id("os.zohara.Calendar")
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.connect_startup(|app| {
        zohara_ui::apply();
        // Whatever the desktop's own setting leaves out, as Zohara's other
        // apps do.
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_decoration_layout(Some(":minimize,maximize,close"));
        }
        let style = gtk::CssProvider::new();
        style.load_from_string(include_str!("app.css"));
        if let Some(display) = gtk::gdk::Display::default() {
            let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3;
            gtk::style_context_add_provider_for_display(&display, &style, priority);
        }
        gtk::Window::set_default_icon_name("os.zohara.Calendar");
        add_actions(app);
    });
    app.connect_activate(|app| with_window(app, Box::new(|_| {})));
    app.connect_open(|app, files, _| {
        let files = files.to_vec();
        with_window(
            app,
            Box::new(move |w| {
                let w = w.clone();
                glib::spawn_future_local(async move {
                    for file in files {
                        dialogs::import(&w, file).await;
                    }
                });
            }),
        );
    });
    app.run()
}

/// Shows the window, and then does `task` in it.
fn with_window(app: &adw::Application, task: Task) {
    let window = OPEN.with_borrow(|open| open.window.clone());
    if let Some(w) = window.filter(|w| w.window.is_visible()) {
        w.window.present();
        return task(&w);
    }
    let first = OPEN.with_borrow_mut(|open| {
        open.window = None;
        let first = open.waiting.is_none();
        open.waiting.get_or_insert_default().push(task);
        first
    });
    if !first {
        return;
    }
    let app = app.clone();
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let started = async {
            let service = Service::connect().await?;
            let calendars = service.call(|api| async move { api.list_calendars().await }).await?;
            Ok::<_, zohara_calendar_client::Error>((service, calendars))
        };
        match started.await {
            Ok((service, calendars)) => {
                let w = Window::new(&app, service, calendars);
                w.window.present();
                let tasks = OPEN.with_borrow_mut(|open| {
                    open.window = Some(w.clone());
                    open.waiting.take()
                });
                for task in tasks.unwrap_or_default() {
                    task(&w);
                }
            }
            Err(error) => {
                eprintln!("zohara-calendar-app: {error}");
                OPEN.with_borrow_mut(|open| open.waiting = None);
                no_service(&app, &message(&error));
            }
        }
    });
}

/// The window when there is no calendar to show.
fn no_service(app: &adw::Application, reason: &str) {
    let retry = gtk::Button::builder().label("Try again").css_classes(["z-main"]).halign(gtk::Align::Center).build();
    let words = format!("{reason}. Your events are safe in their file.");
    let page = adw::StatusPage::builder().title("The calendar did not start").description(words).child(&retry).build();
    let view = adw::ToolbarView::builder().content(&page).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let window = adw::ApplicationWindow::builder().application(app).title("Calendar").content(&view).build();
    window.set_default_size(520, 420);
    retry.connect_clicked(glib::clone!(
        #[weak]
        app,
        #[weak]
        window,
        move |_| {
            with_window(&app, Box::new(|_| {}));
            window.close();
        }
    ));
    window.present();
}

/// What the service, and through it any app, can ask of the window.
fn add_actions(app: &adw::Application) {
    let act = |name: &str, kind: &str, act: fn(&Rc<Window>, &glib::Variant)| {
        let kind = glib::VariantTy::new(kind).expect("a type that is written here");
        let action = gio::SimpleAction::new(name, Some(kind));
        action.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, value| {
                if let Some(value) = value.cloned() {
                    with_window(&app, Box::new(move |w| act(w, &value)));
                }
            }
        ));
        app.add_action(&action);
    };
    act("show", "s", |w, date| {
        let date = date.get::<String>().and_then(|date| date.parse().ok());
        w.go_to(date.unwrap_or_else(|| w.now().date()), None);
    });
    act("open", "(ss)", |w, event| {
        if let Some((id, occurrence)) = event.get::<(String, String)>() {
            w.show_event(id, occurrence);
        }
    });
    act("compose", "a{sv}", |w, fields| form::open(w, form::Draft::filled(w, read_fields(fields))));
}

fn read_fields(fields: &glib::Variant) -> Changes {
    let fields = glib::VariantDict::new(Some(fields));
    let text = |name: &str| fields.lookup::<String>(name).ok().flatten();
    let flag = |name: &str| fields.lookup::<bool>(name).ok().flatten();
    Changes {
        title: text("title"),
        place: text("place"),
        notes: text("notes"),
        link: text("link"),
        color: text("color"),
        tags: fields.lookup("tags").ok().flatten(),
        start: text("start").filter(|start| moment::read(start).is_some()),
        end: text("end"),
        repeat: text("repeat"),
        reminders: fields.lookup("reminders").ok().flatten(),
        status: text("status"),
        busy: flag("busy"),
        private: flag("private"),
        calendar: text("calendar"),
    }
}
