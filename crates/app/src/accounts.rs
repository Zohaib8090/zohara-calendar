//! Connecting Google and Outlook accounts, and what is connected now.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use zohara_calendar_client::{Account, Error};

use crate::dialogs::button_row;
use crate::service::Told;
use crate::window::Window;

const PROVIDERS: [(&str, &str); 2] = [("google", "Google Calendar"), ("microsoft", "Outlook")];

struct Page {
    w: Rc<Window>,
    connected: adw::PreferencesGroup,
    rows: RefCell<Vec<(Account, adw::ActionRow)>>,
    connect: Vec<(&'static str, adw::ActionRow)>,
    wait: adw::ActionRow,
    /// The page to sign in at, while the browser has it.
    waiting: RefCell<Option<String>>,
    /// Something is being asked of the program that fetches.
    busy: Cell<bool>,
}

/// Fills the page of the settings, and keeps it right while it is open.
pub fn fill(w: &Rc<Window>, dialog: &adw::PreferencesDialog, page: &adw::PreferencesPage) {
    let connected = adw::PreferencesGroup::builder().title("Connected").build();
    let refresh = gtk::Button::builder().icon_name("view-refresh-symbolic").css_classes(["flat"]).build();
    refresh.set_tooltip_text(Some("Fetch events now"));
    refresh.set_action_name(Some("win.refresh"));
    connected.set_header_suffix(Some(&refresh));
    connected.set_visible(false);
    page.add(&connected);

    let group = adw::PreferencesGroup::builder().title("Connect an account").build();
    group.set_description(Some(
        "See your events from there in this calendar. It can only read them, so changes are still made there.",
    ));
    let connect: Vec<_> = PROVIDERS.iter().map(|(id, name)| (*id, button_row(name))).collect();
    for (_, row) in &connect {
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        row.set_visible(false);
        group.add(row);
    }
    let wait = adw::ActionRow::builder().title("Waiting for your browser").visible(false).build();
    wait.set_subtitle("Sign in there, then come back");
    group.add(&wait);
    page.add(&group);

    let this = Rc::new(Page {
        w: w.clone(),
        connected,
        rows: RefCell::default(),
        connect,
        wait,
        waiting: RefCell::default(),
        busy: Cell::new(false),
    });
    let (again, cancel) = (gtk::Button::with_label("Open again"), gtk::Button::with_label("Cancel"));
    for button in [&again, &cancel] {
        button.set_valign(gtk::Align::Center);
        this.wait.add_suffix(button);
    }
    let weak = Rc::downgrade(&this);
    again.connect_clicked(move |_| {
        let Some(this) = weak.upgrade() else { return };
        let page = this.waiting.borrow().clone();
        if let Some(page) = page {
            this.browse(&page);
        }
    });
    let weak = Rc::downgrade(&this);
    cancel.connect_clicked(move |_| {
        let Some(this) = weak.upgrade() else { return };
        this.stop_waiting();
        glib::spawn_future_local(async move {
            if let Err(error) = this.w.service.sync(|api| async move { api.cancel().await }).await {
                this.w.trouble(&error);
            }
        });
    });
    for (id, row) in &this.connect {
        let (weak, id) = (Rc::downgrade(&this), *id);
        row.connect_activated(move |_| {
            if let Some(this) = weak.upgrade() {
                this.connect(id);
            }
        });
    }

    glib::spawn_future_local(listen(Rc::downgrade(&this), w.service.sync_signals()));
    // The page lives until the settings are closed. A sign-in that is still
    // open in the browser goes on without it.
    let keep = Cell::new(Some(this.clone()));
    dialog.connect_closed(move |_| drop(keep.take()));
    glib::spawn_future_local(async move {
        match this.w.service.sync(|api| async move { api.list_providers().await }).await {
            Ok(known) => {
                for (id, row) in &this.connect {
                    row.set_visible(known.iter().any(|one| one == id));
                }
                if known.is_empty() {
                    group.set_description(Some("This test build cannot connect to Google or Outlook yet."));
                }
                this.look().await;
            }
            Err(error) => this.w.trouble(&error),
        }
    });
}

async fn listen(page: Weak<Page>, mut told: tokio::sync::mpsc::UnboundedReceiver<Told>) {
    while let Some(told) = told.recv().await {
        let Some(this) = page.upgrade() else { return };
        match told {
            Told::Accounts => this.look().await,
            Told::SignInEnded(problem) => {
                this.stop_waiting();
                this.look().await;
                if !problem.is_empty() {
                    this.w.tell(&problem);
                } else {
                    this.w.window.present();
                }
            }
        }
    }
}

impl Page {
    fn stop_waiting(&self) {
        self.waiting.take();
        self.wait.set_visible(false);
        self.connect.iter().for_each(|(_, row)| row.set_sensitive(true));
    }

    fn browse(&self, page: &str) {
        let (w, address) = (self.w.clone(), page.to_owned());
        gtk::UriLauncher::new(page).launch(Some(&self.w.window), gtk::gio::Cancellable::NONE, move |done| {
            // Not every desktop has the portal that this goes through first.
            let context = gtk::gio::AppLaunchContext::NONE;
            if done.is_err() && gtk::gio::AppInfo::launch_default_for_uri(&address, context).is_err() {
                w.tell("The browser could not be opened");
            }
        });
    }

    fn connect(self: &Rc<Self>, provider: &'static str) {
        if self.busy.replace(true) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            let page = this.w.service.sync(move |api| async move { api.connect(provider).await }).await;
            this.busy.set(false);
            match page {
                Ok(page) => {
                    this.browse(&page);
                    this.waiting.replace(Some(page));
                    this.wait.set_visible(true);
                    this.connect.iter().for_each(|(_, row)| row.set_sensitive(false));
                }
                Err(error) => this.w.trouble(&error),
            }
        });
    }

    async fn look(self: &Rc<Self>) {
        let accounts = match self.w.service.sync(|api| async move { api.list_accounts().await }).await {
            Ok(accounts) => accounts,
            Err(error) => return self.w.trouble(&error),
        };
        // It tells several times a minute that it has looked. The rows stay
        // then, or a button would go away under the pointer.
        let is_same =
            |(old, new): (&(Account, adw::ActionRow), &Account)| old.0.id == new.id && old.0.state == new.state;
        let same = self.rows.borrow().len() == accounts.len() && self.rows.borrow().iter().zip(&accounts).all(is_same);
        if same {
            for ((_, row), account) in self.rows.borrow().iter().zip(&accounts) {
                row.set_subtitle(&self.subtitle(account));
            }
            return;
        }
        for (_, row) in self.rows.take() {
            self.connected.remove(&row);
        }
        self.connected.set_visible(!accounts.is_empty());
        for account in accounts {
            let row = self.row(&account);
            self.connected.add(&row);
            self.rows.borrow_mut().push((account, row));
        }
    }

    fn row(self: &Rc<Self>, account: &Account) -> adw::ActionRow {
        let kind = PROVIDERS.iter().find(|(id, _)| *id == account.provider);
        let (provider, _) = kind.copied().unwrap_or(PROVIDERS[0]);
        let row = adw::ActionRow::builder().use_markup(false).title(&account.name).build();
        row.set_subtitle(&self.subtitle(account));
        if account.state == "sign-in" {
            let again = gtk::Button::builder().label("Sign in again").valign(gtk::Align::Center).build();
            again.add_css_class("z-main");
            let weak = Rc::downgrade(self);
            again.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.connect(provider);
                }
            });
            row.add_suffix(&again);
        }
        let end = gtk::Button::builder().label("Disconnect").valign(gtk::Align::Center).build();
        let (weak, account) = (Rc::downgrade(self), account.clone());
        end.connect_clicked(move |end| {
            if let Some(this) = weak.upgrade() {
                this.disconnect(&account, end);
            }
        });
        row.add_suffix(&end);
        row
    }

    fn subtitle(&self, account: &Account) -> String {
        let name = PROVIDERS.iter().find(|(id, _)| *id == account.provider).map_or("", |(_, name)| name);
        format!("{name}. {}", self.state(account))
    }

    fn state(&self, account: &Account) -> String {
        match account.state.as_str() {
            "new" => "Fetching events for the first time".into(),
            "offline" => "No connection. It tries again by itself".into(),
            "busy" => "Too many requests. It waits a little and tries again by itself".into(),
            "sign-in" => "The sign-in has ended".into(),
            "keyring" | "failed" => account.problem.clone(),
            _ => {
                let at = jiff::Timestamp::from_second(account.fetched).unwrap_or_default();
                let at = self.w.zone().to_datetime(at);
                let time = crate::words::time(at.time(), self.w.prefs.borrow().twelve_hours);
                if at.date() == self.w.now().date() {
                    format!("Up to date at {time}")
                } else {
                    format!("Last fetched on {}", crate::words::long_date(at.date()))
                }
            }
        }
    }

    fn disconnect(self: &Rc<Self>, account: &Account, button: &gtk::Button) {
        let words = "Its events are removed from this calendar and the sign-in is forgotten. Nothing changes in the account itself.";
        let ask = adw::AlertDialog::new(Some(&format!("Disconnect {}?", account.name)), Some(words));
        ask.add_responses(&[("keep", "Keep it"), ("end", "Disconnect")]);
        ask.set_response_appearance("end", adw::ResponseAppearance::Destructive);
        ask.set_close_response("keep");
        let (this, id, button) = (self.clone(), account.id.clone(), button.clone());
        glib::spawn_future_local(async move {
            if ask.choose_future(Some(&this.w.window)).await != "end" {
                return;
            }
            button.set_sensitive(false);
            let done: Result<(), Error> = this.w.service.sync(|api| async move { api.disconnect(&id).await }).await;
            if let Err(error) = done {
                button.set_sensitive(true);
                this.w.trouble(&error);
            }
            this.look().await;
        });
    }
}
