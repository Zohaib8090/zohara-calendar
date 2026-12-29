//! The smaller tasks: calendars, files, deleted events and help.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use jiff::Timestamp;
use jiff::civil::Date;
use zohara_calendar_client::{CalendarChanges, CalendarInfo, FileReport, moment};

use crate::form::Reminders;
use crate::window::Window;
use crate::{chip, colors, words};

/// Bigger files than this are not calendars.
const MAX_FILE: i64 = 64 * 1024 * 1024;

fn sheet(title: &str, page: &impl IsA<gtk::Widget>, width: i32) -> (adw::Dialog, adw::HeaderBar) {
    let head = adw::HeaderBar::new();
    let view = adw::ToolbarView::builder().content(page).build();
    view.add_top_bar(&head);
    (adw::Dialog::builder().title(title).child(&view).content_width(width).build(), head)
}

/// A row that does something when it is pressed.
pub fn button_row(title: &str) -> adw::ActionRow {
    adw::ActionRow::builder().title(title).activatable(true).build()
}

/// Makes a calendar, or changes one.
pub fn calendar(w: &Rc<Window>, now: Option<CalendarInfo>) {
    let twelve = w.prefs.borrow().twelve_hours;
    let used: Vec<String> = w.calendars.borrow().iter().map(|c| c.color.to_lowercase()).collect();
    let free = zohara_ui::ACCENTS.iter().find(|(_, color)| !used.contains(&(*color).to_owned()));
    let color = now.as_ref().map_or(free.map_or(colors::USUAL, |(_, color)| color).to_owned(), |c| c.color.clone());

    let name = adw::EntryRow::builder().title("Name").activates_default(true).build();
    name.set_text(now.as_ref().map_or("", |c| c.name.as_str()));
    let chosen = Rc::new(RefCell::new(color.clone()));
    let color_row = adw::ActionRow::builder().title("Colour").build();
    let choose = chosen.clone();
    color_row.add_suffix(&colors::picker(&color, None, move |new| new.clone_into(&mut choose.borrow_mut())));
    let is_default = now.as_ref().is_some_and(|c| c.default);
    let default = adw::SwitchRow::builder().title("New events go here").active(is_default).build();
    // There is always one; it changes by choosing another.
    default.set_sensitive(!is_default);
    let (timed, whole) = match &now {
        Some(calendar) => (calendar.reminders.clone(), calendar.day_reminders.clone()),
        None => (vec![15], Vec::new()),
    };
    let timed = Reminders::new("Reminders for new events", timed, false, twelve);
    let whole = Reminders::new("Reminders for new whole-day events", whole, true, twelve);

    let page = adw::PreferencesPage::new();
    let about = adw::PreferencesGroup::new();
    about.add(&name);
    about.add(&color_row);
    about.add(&default);
    page.add(&about);
    page.add(&timed.group);
    page.add(&whole.group);
    let title = if now.is_some() { "Calendar" } else { "New calendar" };
    let (dialog, head) = sheet(title, &page, 460);
    dialog.set_content_height(520);
    head.set_show_end_title_buttons(false);
    let (cancel, save) = (gtk::Button::with_label("Cancel"), gtk::Button::with_label("Save"));
    save.add_css_class("z-main");
    head.pack_start(&cancel);
    head.pack_end(&save);
    dialog.set_default_widget(Some(&save));
    dialog.set_focus(Some(&name));
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));

    if let Some(calendar) = &now {
        let last = adw::PreferencesGroup::new();
        let export = button_row("Save as a file…");
        let delete = button_row("Delete this calendar");
        delete.set_visible(w.own_calendars().len() > 1);
        last.add(&export);
        last.add(&delete);
        page.add(&last);
        let (weak, id) = (Rc::downgrade(w), calendar.id.clone());
        export.connect_activated(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
                if let Some(w) = weak.upgrade() {
                    self::export(&w, Some(id.clone()));
                }
            }
        ));
        let (weak, calendar) = (Rc::downgrade(w), calendar.clone());
        delete.connect_activated(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
                let (Some(w), calendar) = (weak.upgrade(), calendar.clone()) else { return };
                glib::spawn_future_local(async move {
                    let id = calendar.id.clone();
                    match w.service.call(|api| async move { api.delete_calendar(&id).await }).await {
                        Ok(revision) => w.did(revision, &format!("Deleted {} and its events", calendar.name)),
                        Err(error) => w.trouble(&error),
                    }
                });
            }
        ));
    }

    let weak = Rc::downgrade(w);
    save.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            let Some(w) = weak.upgrade() else { return };
            let text = name.text().trim().to_owned();
            if text.is_empty() {
                name.grab_focus();
                return;
            }
            let changes = CalendarChanges {
                name: Some(text.clone()),
                color: Some(chosen.borrow().clone()),
                hidden: None,
                default: (default.is_active() && !is_default).then_some(true),
                reminders: Some(timed.minutes.borrow().clone()),
                day_reminders: Some(whole.minutes.borrow().clone()),
            };
            let id = now.as_ref().map(|c| c.id.clone());
            glib::spawn_future_local(async move {
                let done = match id {
                    Some(id) => w.service.call(|api| async move { api.update_calendar(&id, &changes).await }).await,
                    None => {
                        let made = w.service.call(|api| async move { api.create_calendar(&changes).await });
                        made.await.map(|(_, revision)| revision)
                    }
                };
                match done {
                    Ok(revision) => {
                        dialog.close();
                        w.did(revision, &format!("Saved {text}"));
                    }
                    Err(error) => w.trouble(&error),
                }
            });
        }
    ));
    dialog.present(Some(&w.window));
}

pub fn go_to(w: &Rc<Window>) {
    let entry = gtk::Entry::builder().placeholder_text("2027-01-05").activates_default(true).build();
    entry.set_text(&w.date.get().to_string());
    entry.set_width_request(200);
    let dialog = adw::AlertDialog::new(Some("Go to a date"), None);
    dialog.set_extra_child(Some(&entry));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("go", "Go");
    dialog.set_default_response(Some("go"));
    dialog.set_close_response("cancel");
    dialog.set_focus(Some(&entry));
    entry.connect_changed(glib::clone!(
        #[weak]
        dialog,
        move |entry| dialog.set_response_enabled("go", entry.text().trim().parse::<Date>().is_ok())
    ));
    let w = w.clone();
    glib::spawn_future_local(async move {
        let answer = dialog.choose_future(Some(&w.window)).await;
        if let (true, Ok(date)) = (answer == "go", entry.text().trim().parse()) {
            w.go_to(date, None);
        }
    });
}

fn filter() -> gio::ListStore {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Calendar files"));
    filter.add_mime_type("text/calendar");
    filter.add_suffix("ics");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    filters
}

pub fn choose_file(w: &Rc<Window>) {
    let w = w.clone();
    glib::spawn_future_local(async move {
        let chooser = gtk::FileDialog::builder().title("Import a calendar file").filters(&filter()).build();
        if let Ok(file) = chooser.open_future(Some(&w.window)).await {
            import(&w, file).await;
        }
    });
}

/// Shows what is in a file, and adds it if that is what they want.
pub async fn import(w: &Rc<Window>, file: gio::File) {
    let name = file.basename().map(|name| name.display().to_string()).unwrap_or_default();
    let size = file.query_info_future("standard::size", gio::FileQueryInfoFlags::NONE, glib::Priority::DEFAULT).await;
    if size.as_ref().is_ok_and(|info| info.size() > MAX_FILE) {
        return w.tell(&format!("{name} is too large to be a calendar."));
    }
    let bytes = match file.load_contents_future().await {
        Ok((bytes, _)) => bytes.to_vec(),
        Err(error) => return w.tell(&format!("{name} could not be read: {}", error.message())),
    };
    let copy = bytes.clone();
    let look = match w.service.call(|api| async move { api.preview_ics(&copy).await }).await {
        Ok(look) => look,
        Err(error) => return w.trouble(&error),
    };
    if look.added + look.updated == 0 {
        let known = look.unchanged > 0;
        return w.tell(if known {
            "Everything in this file is already here."
        } else {
            "There are no events in this file."
        });
    }
    let body = describe(&look);
    let dialog =
        adw::AlertDialog::new(Some(&format!("Add {}?", words::count(look.added + look.updated, "event"))), None);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.append(&gtk::Label::builder().label(&body).wrap(true).xalign(0.0).max_width_chars(44).build());
    let menu = crate::peek::calendar_menu(w, "");
    let calendars = w.own_calendars();
    if calendars.len() > 1 {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&gtk::Label::new(Some("Add to")));
        menu.set_hexpand(true);
        row.append(&menu);
        page.append(&row);
    }
    dialog.set_extra_child(Some(&page));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("add", "Add");
    dialog.set_default_response(Some("add"));
    dialog.set_close_response("cancel");
    if dialog.choose_future(Some(&w.window)).await != "add" {
        return;
    }
    let calendar = calendars.get(menu.selected() as usize).map(|c| c.id.clone()).unwrap_or_default();
    match w.service.call(|api| async move { api.import_ics(&calendar, &bytes).await }).await {
        Ok(done) => {
            let mut said = format!("Added {}", words::count(done.added, "event"));
            if done.updated > 0 {
                said.push_str(&format!(", updated {}", done.updated));
            }
            w.did(done.revision, &said);
        }
        Err(error) => w.trouble(&error),
    }
}

fn describe(look: &FileReport) -> String {
    let mut lines: Vec<String> = look.titles.iter().take(5).map(|title| format!("• {title}")).collect();
    let all = (look.added + look.updated + look.unchanged) as usize;
    if all > lines.len() {
        lines.push(format!("and {} more", all - lines.len()));
    }
    if look.updated > 0 {
        lines.push(format!("\n{} will be brought up to date.", words::count(look.updated, "event")));
    }
    if look.unchanged > 0 {
        lines.push(format!("\n{} already here.", words::count(look.unchanged, "event")));
    }
    for note in look.notes.iter().take(4) {
        lines.push(format!("\n{note}"));
    }
    lines.join("\n")
}

/// Saves a calendar as a file that every other calendar can read.
pub fn export(w: &Rc<Window>, id: Option<String>) {
    let w = w.clone();
    glib::spawn_future_local(async move {
        let calendars = w.own_calendars();
        let chosen = match id {
            Some(id) => calendars.into_iter().find(|c| c.id == id),
            None if calendars.len() == 1 => calendars.into_iter().next(),
            None => {
                let menu = crate::peek::calendar_menu(&w, "");
                let dialog = adw::AlertDialog::new(Some("Save which calendar?"), None);
                dialog.set_extra_child(Some(&menu));
                dialog.add_response("cancel", "Cancel");
                dialog.add_response("save", "Save as…");
                dialog.set_default_response(Some("save"));
                dialog.set_close_response("cancel");
                if dialog.choose_future(Some(&w.window)).await != "save" {
                    return;
                }
                calendars.into_iter().nth(menu.selected() as usize)
            }
        };
        let Some(calendar) = chosen else { return };
        let id = calendar.id.clone();
        let bytes = match w.service.call(|api| async move { api.export_ics(&id).await }).await {
            Ok(bytes) => bytes,
            Err(error) => return w.trouble(&error),
        };
        let name = calendar.name.replace(['/', '\0'], "-");
        let chooser = gtk::FileDialog::builder().title("Save a calendar").initial_name(format!("{name}.ics")).build();
        let Ok(file) = chooser.save_future(Some(&w.window)).await else { return };
        let saved = file.replace_contents_future(bytes, None, false, gio::FileCreateFlags::PRIVATE).await;
        match saved {
            Ok(_) => w.tell(&format!("Saved {}", calendar.name)),
            Err((_, error)) => w.tell(&format!("It could not be saved: {}", error.message())),
        }
    });
}

/// The events of the last 30 days that can come back.
pub fn deleted(w: &Rc<Window>) {
    let w = w.clone();
    glib::spawn_future_local(async move {
        let gone = match w.service.call(|api| async move { api.list_deleted().await }).await {
            Ok(gone) => gone,
            Err(error) => return w.trouble(&error),
        };
        let page = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::builder().description("Deleted events are kept for 30 days.").build();
        page.add(&group);
        let (dialog, _) = sheet("Deleted events", &page, 460);
        dialog.set_content_height(480);
        if gone.is_empty() {
            group.add(&adw::ActionRow::builder().title("Nothing was deleted").css_classes(["z-dim"]).build());
        }
        let zone = w.zone();
        for past in gone {
            let title = if past.title.is_empty() { "No title" } else { &past.title };
            let row = adw::ActionRow::builder().use_markup(false).title(title).build();
            let start = moment::read(&past.start).map(|when| words::date(when.date())).unwrap_or_default();
            let at = Timestamp::from_second(past.at).map(|at| zone.to_datetime(at).date());
            let when = at.map(|day| words::near(day, w.now().date()).map_or(words::date(day), str::to_lowercase));
            row.set_subtitle(&format!("{start}, deleted {}", when.unwrap_or_default()));
            let button = gtk::Button::builder().label("Restore").valign(gtk::Align::Center).build();
            let (weak, name) = (Rc::downgrade(&w), title.to_owned());
            button.connect_clicked(glib::clone!(
                #[weak]
                row,
                move |button| {
                    let Some(w) = weak.upgrade() else { return };
                    let name = name.clone();
                    button.set_sensitive(false);
                    let button = button.clone();
                    glib::spawn_future_local(async move {
                        match w.service.call(|api| async move { api.undo(past.revision).await }).await {
                            Ok(revision) => {
                                row.set_subtitle("Restored");
                                w.did(revision, &format!("Restored “{name}”"));
                            }
                            Err(error) => {
                                button.set_sensitive(true);
                                w.trouble(&error);
                            }
                        }
                    });
                }
            ));
            row.add_suffix(&button);
            group.add(&row);
        }
        dialog.present(Some(&w.window));
    });
}

pub fn keys(w: &Rc<Window>) {
    let groups: [(&str, &[(&str, &str)]); 3] = [
        (
            "Getting around",
            &[
                ("Today", "T"),
                ("Day, week, month, agenda", "1 2 3 4"),
                ("Before and after", "Page Up, Page Down"),
                ("Another day", "Arrows"),
                ("Go to a date", "Ctrl+G"),
                ("Search", "Ctrl+F"),
                ("Sidebar", "F9"),
            ],
        ),
        (
            "Events",
            &[
                ("New event", "N"),
                ("From event to event", "Tab"),
                ("Open the event", "Enter"),
                ("Delete the event", "Delete"),
                ("Undo", "Ctrl+Z"),
                ("Redo", "Ctrl+Shift+Z"),
            ],
        ),
        (
            "Everything else",
            &[
                ("Refresh from your accounts", "F5"),
                ("Import a file", "Ctrl+O"),
                ("Settings", "Ctrl+,"),
                ("Close", "Ctrl+W"),
            ],
        ),
    ];
    let page = adw::PreferencesPage::new();
    for (title, keys) in groups {
        let group = adw::PreferencesGroup::builder().title(title).build();
        for (what, key) in keys {
            let row = adw::ActionRow::builder().title(*what).build();
            let label = gtk::Label::builder().label(*key).css_classes(["keys"]).valign(gtk::Align::Center).build();
            row.add_suffix(&label);
            group.add(&row);
        }
        page.add(&group);
    }
    let (dialog, _) = sheet("Keyboard shortcuts", &page, 460);
    dialog.set_content_height(620);
    dialog.present(Some(&w.window));
}

pub fn about(w: &Rc<Window>) {
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    crate::window::margins(&page, 24);
    page.set_margin_top(4);
    let icon = gtk::Image::builder().icon_name("os.zohara.Calendar").pixel_size(72).build();
    page.append(&icon);
    let name = gtk::Label::builder().label("Calendar").css_classes(["z-title"]).build();
    page.append(&name);
    let version = format!("Version {}, for Zohara OS", env!("CARGO_PKG_VERSION"));
    page.append(&gtk::Label::builder().label(version).css_classes(["z-dim"]).build());
    let words = "Your events stay on this computer, in one file that only you can read. No event is ever sent anywhere. \
         Events of accounts that you connect are only copied from there to here.";
    page.append(&gtk::Label::builder().label(words).wrap(true).justify(gtk::Justification::Center).build());
    let who = chip::label("Made by Zohaib Baig", "z-dim");
    who.set_halign(gtk::Align::Center);
    page.append(&who);
    let (dialog, _) = sheet("About", &page, 360);
    dialog.present(Some(&w.window));
}
