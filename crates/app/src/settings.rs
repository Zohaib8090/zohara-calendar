//! How the calendar looks, how it reminds, and which apps may use it.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use zohara_calendar_client::{AppAccess, Settings};

use crate::prefs::Prefs;
use crate::window::Window;
use crate::words;

fn combo(title: &str, choices: &[&str], now: u32) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(choices)).build();
    row.set_selected(now);
    row
}

fn change(w: &Rc<Window>, change: impl FnOnce(&mut Prefs)) {
    change(&mut w.prefs.borrow_mut());
    w.prefs.borrow().save();
    w.reload();
}

pub fn open(w: &Rc<Window>) {
    let prefs = w.prefs.borrow().clone();
    let dialog = adw::PreferencesDialog::builder().title("Settings").search_enabled(false).build();
    dialog.set_content_height(620);

    let look = adw::PreferencesPage::builder().title("General").icon_name("emblem-system-symbolic").build();
    let page = adw::PreferencesGroup::builder().title("The page").build();
    let days: Vec<&str> = words::DAYS.iter().map(|day| words::weekday(*day)).collect();
    let first = combo("Weeks begin on", &days, u32::from(prefs.first_day));
    let clock = combo("Time", &["16:00", "4 PM"], u32::from(prefs.twelve_hours));
    let numbers = adw::SwitchRow::builder().title("Week numbers").active(prefs.week_numbers).build();
    page.add(&first);
    page.add(&clock);
    page.add(&numbers);
    look.add(&page);

    let hijri = adw::PreferencesGroup::builder().title("Hijri dates").build();
    let show = adw::SwitchRow::builder().title("Show Hijri dates").active(prefs.hijri).build();
    let adjust = combo(
        "Moon sighting",
        &["2 days earlier", "1 day earlier", "As calculated", "1 day later", "2 days later"],
        // A month that begins later has a smaller date today.
        (2 - i32::from(prefs.hijri_adjust.clamp(-2, 2))) as u32,
    );
    adjust.set_subtitle("When the month began here");
    adjust.set_sensitive(prefs.hijri);
    hijri.add(&show);
    hijri.add(&adjust);
    look.add(&hijri);

    let weak = Rc::downgrade(w);
    let with = move |act: crate::window::Act| {
        let weak = weak.clone();
        move || {
            if let Some(w) = weak.upgrade() {
                act(&w);
            }
        }
    };
    let row = first.clone();
    let act = with(Box::new(move |w| change(w, |p| p.first_day = row.selected() as u8)));
    first.connect_selected_notify(move |_| act());
    let row = clock.clone();
    let act = with(Box::new(move |w| change(w, |p| p.twelve_hours = row.selected() == 1)));
    clock.connect_selected_notify(move |_| act());
    let row = numbers.clone();
    let act = with(Box::new(move |w| change(w, |p| p.week_numbers = row.is_active())));
    numbers.connect_active_notify(move |_| act());
    let (row, other) = (show.clone(), adjust.clone());
    let act = with(Box::new(move |w| {
        other.set_sensitive(row.is_active());
        change(w, |p| p.hijri = row.is_active());
    }));
    show.connect_active_notify(move |_| act());
    let row = adjust.clone();
    let act = with(Box::new(move |w| change(w, |p| p.hijri_adjust = 2 - row.selected() as i8)));
    adjust.connect_selected_notify(move |_| act());

    let remind = adw::PreferencesGroup::builder().title("Reminders").build();
    let sound = adw::SwitchRow::builder().title("Play a sound").build();
    let hide = adw::SwitchRow::builder().title("Hide what the event is").build();
    hide.set_subtitle("Reminders say only when, for a screen that others can see");
    remind.add(&sound);
    remind.add(&hide);
    look.add(&remind);
    dialog.add(&look);

    let apps = adw::PreferencesPage::builder().title("Apps").icon_name("security-medium-symbolic").build();
    dialog.add(&apps);
    dialog.present(Some(&w.window));

    let w = w.clone();
    glib::spawn_future_local(async move {
        match w.service.manage(|api| async move { api.settings().await }).await {
            Ok(settings) => {
                sound.set_active(settings.sound.unwrap_or(true));
                hide.set_active(settings.hide_details.unwrap_or(false));
                for (row, is_sound) in [(sound, true), (hide, false)] {
                    let weak = Rc::downgrade(&w);
                    row.connect_active_notify(move |row| {
                        let Some(w) = weak.upgrade() else { return };
                        let on = Some(row.is_active());
                        let changes = if is_sound {
                            Settings { sound: on, ..Settings::default() }
                        } else {
                            Settings { hide_details: on, ..Settings::default() }
                        };
                        glib::spawn_future_local(async move {
                            let done = w.service.manage(|api| async move { api.change_settings(&changes).await }).await;
                            if let Err(error) = done {
                                w.trouble(&error);
                            }
                        });
                    });
                }
            }
            Err(error) => w.trouble(&error),
        }
        match w.service.manage(|api| async move { api.list_apps().await }).await {
            Ok(found) => list_apps(&w, &apps, found),
            Err(error) => w.trouble(&error),
        }
    });
}

const LEVELS: [(&str, &str); 4] = [
    ("add", "Add events"),
    ("busy", "See when you are busy"),
    ("read", "See your events"),
    ("full", "Change and delete events"),
];

fn list_apps(w: &Rc<Window>, page: &adw::PreferencesPage, apps: Vec<AppAccess>) {
    let words = "Any app can ask to use your calendar. You are asked once, and can change your mind here.";
    let group = adw::PreferencesGroup::builder().title("Apps that asked").description(words).build();
    page.add(&group);
    if apps.is_empty() {
        group.add(&adw::ActionRow::builder().title("No app has asked yet").css_classes(["z-dim"]).build());
    }
    for app in apps {
        let row = adw::ExpanderRow::builder().use_markup(false).title(&app.name).build();
        if app.app != app.name {
            row.set_subtitle(&app.app);
        }
        let mut switches = Vec::new();
        for (level, words) in LEVELS {
            let switch = adw::SwitchRow::builder().title(words).build();
            switch.set_active(app.allowed.iter().any(|allowed| allowed == level));
            row.add_row(&switch);
            switches.push((level, switch));
        }
        let forget = crate::dialogs::button_row("Forget this app");
        row.add_row(&forget);
        let (weak, id, all) = (Rc::downgrade(w), app.app.clone(), Rc::new(switches));
        for (_, switch) in all.iter() {
            let (weak, id, all) = (weak.clone(), id.clone(), Rc::downgrade(&all));
            switch.connect_active_notify(move |_| {
                let (Some(w), Some(all)) = (weak.upgrade(), all.upgrade()) else { return };
                let levels: Vec<&'static str> = all.iter().filter(|(_, s)| s.is_active()).map(|(l, _)| *l).collect();
                let id = id.clone();
                glib::spawn_future_local(async move {
                    let done = w.service.manage(|api| async move { api.set_access(&id, &levels).await }).await;
                    if let Err(error) = done {
                        w.trouble(&error);
                    }
                });
            });
        }
        forget.connect_activated(glib::clone!(
            #[weak]
            group,
            #[weak]
            row,
            move |_| {
                // Holds the switches for as long as the row is there.
                let _ = &all;
                let (Some(w), id) = (weak.upgrade(), id.clone()) else { return };
                group.remove(&row);
                glib::spawn_future_local(async move {
                    if let Err(error) = w.service.manage(|api| async move { api.forget_app(&id).await }).await {
                        w.trouble(&error);
                    }
                });
            }
        ));
        group.add(&row);
    }
}
