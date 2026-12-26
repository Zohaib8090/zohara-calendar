//! How the calendar looks, how it reminds, whose events it shows, and which
//! apps may use it.

use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use zohara_calendar_client::{AppAccess, Error, Region, Settings};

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
    hijri.add(&show);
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
    let row = show.clone();
    let act = with(Box::new(move |w| change(w, |p| p.hijri = row.is_active())));
    show.connect_active_notify(move |_| act());

    let remind = adw::PreferencesGroup::builder().title("Reminders").build();
    let sound = adw::SwitchRow::builder().title("Play a sound").build();
    let hide = adw::SwitchRow::builder().title("Hide what the event is").build();
    hide.set_subtitle("Reminders say only when, for a screen that others can see");
    remind.add(&sound);
    remind.add(&hide);
    look.add(&remind);
    dialog.add(&look);

    let days = adw::PreferencesPage::builder().title("Holidays").icon_name("x-office-calendar-symbolic").build();
    dialog.add(&days);
    let accounts = adw::PreferencesPage::builder().title("Accounts").icon_name("avatar-default-symbolic").build();
    dialog.add(&accounts);
    crate::accounts::fill(w, &dialog, &accounts);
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
        if let Err(error) = list_holidays(&w, &days).await {
            w.trouble(&error);
        }
        match w.service.manage(|api| async move { api.list_apps().await }).await {
            Ok(found) => list_apps(&w, &apps, found),
            Err(error) => w.trouble(&error),
        }
    });
}

/// Saves one of the service's settings.
fn save(w: &Rc<Window>, changes: Settings) -> impl Future<Output = bool> + use<> {
    let w = w.clone();
    async move {
        let done = w.service.manage(|api| async move { api.change_settings(&changes).await }).await;
        if let Err(error) = &done {
            w.trouble(error);
        }
        done.is_ok()
    }
}

const MOONS: [(&str, &str); 6] = [
    ("", ""),
    ("-2", "2 days earlier"),
    ("-1", "1 day earlier"),
    ("0", "As calculated"),
    ("1", "1 day later"),
    ("2", "2 days later"),
];

/// Whose holidays and which religious days are shown.
async fn list_holidays(w: &Rc<Window>, page: &adw::PreferencesPage) -> Result<(), Error> {
    let known = w.service.manage(|api| async move {
        Ok((api.settings().await?, api.region().await?, api.list_countries().await?, api.list_religions().await?))
    });
    let (settings, region, countries, religions) = known.await?;

    let public = adw::PreferencesGroup::builder().title("Public holidays").build();
    let shown = adw::SwitchRow::builder().title("Show public holidays").build();
    shown.set_active(settings.holidays.unwrap_or(true));
    let chosen = settings.country.unwrap_or_default();
    let mut names = vec!["Find out by itself".to_owned()];
    names.extend(countries.iter().map(|(_, name)| name.clone()));
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let now = countries.iter().position(|(code, _)| *code == chosen).map_or(0, |at| at + 1);
    let country = combo("Country", &names, now as u32);
    let words = gtk::PropertyExpression::new(gtk::StringObject::static_type(), gtk::Expression::NONE, "string");
    country.set_expression(Some(&words));
    country.set_enable_search(true);
    let locate = adw::SwitchRow::builder().title("Use my location").build();
    locate.set_subtitle(
        "Asks this computer’s location service which country you are in. Without it, the time zone says so",
    );
    locate.set_active(settings.use_location.unwrap_or(true));
    locate.set_sensitive(now == 0);
    let found = {
        let country = country.clone();
        move |region: &Region| {
            let how = if region.found_by == "location" { "from your location" } else { "from your time zone" };
            let text = if region.country.is_empty() {
                "Not found yet. Please choose it".to_owned()
            } else {
                format!("{}, {how}", region.name)
            };
            country.set_subtitle(if country.selected() == 0 { &text } else { "" });
        }
    };
    found(&region);
    for row in [shown.upcast_ref::<gtk::Widget>(), country.upcast_ref(), locate.upcast_ref()] {
        public.add(row);
    }
    page.add(&public);

    let own = adw::PreferencesGroup::builder().title("Religious days").build();
    own.set_description(Some("Each has its own colour. At first you see what is usual in your country."));
    let mut switches = Vec::new();
    for religion in religions {
        let row = adw::SwitchRow::builder().title(&religion.name).active(religion.shown).build();
        let mark = crate::colors::mark(&religion.color, 16);
        mark.set_valign(gtk::Align::Center);
        row.add_prefix(&mark);
        own.add(&row);
        switches.push((religion.id, row));
    }
    page.add(&own);

    let hijri = adw::PreferencesGroup::builder().title("Islamic months").build();
    let choices: Vec<&str> =
        MOONS.iter().map(|(_, words)| if words.is_empty() { "As usual here" } else { *words }).collect();
    let wanted = settings.moon.unwrap_or_default();
    let at = MOONS.iter().position(|(days, _)| *days == wanted).unwrap_or(0);
    let moon = combo("Moon sighting", &choices, at as u32);
    moon.set_subtitle("When the month began here. Ramadan, Eid and the Hijri dates follow it");
    hijri.add(&moon);
    page.add(&hijri);

    let weak = Rc::downgrade(w);
    shown.connect_active_notify(move |row| {
        let Some(w) = weak.upgrade() else { return };
        glib::spawn_future_local(save(&w, Settings { holidays: Some(row.is_active()), ..Settings::default() }));
    });
    let weak = Rc::downgrade(w);
    let look = move |changes: Settings| {
        let (weak, found) = (weak.clone(), found.clone());
        glib::spawn_future_local(async move {
            let Some(w) = weak.upgrade() else { return };
            if save(&w, changes).await
                && let Ok(region) = w.service.manage(|api| async move { api.region().await }).await
            {
                found(&region);
            }
        });
    };
    let ask = look.clone();
    country.connect_selected_notify(glib::clone!(
        #[weak]
        locate,
        move |row| {
            let at = row.selected() as usize;
            locate.set_sensitive(at == 0);
            let code = at.checked_sub(1).and_then(|at| countries.get(at)).map(|(code, _)| code.clone());
            ask(Settings { country: Some(code.unwrap_or_default()), ..Settings::default() });
        }
    ));
    locate.connect_active_notify(move |row| {
        look(Settings { use_location: Some(row.is_active()), ..Settings::default() });
    });
    let switches = Rc::new(switches);
    for (_, row) in switches.iter() {
        let (weak, all) = (Rc::downgrade(w), Rc::downgrade(&switches));
        row.connect_active_notify(move |_| {
            let (Some(w), Some(all)) = (weak.upgrade(), all.upgrade()) else { return };
            let on = all.iter().filter(|(_, row)| row.is_active()).map(|(id, _)| id.clone()).collect();
            glib::spawn_future_local(save(&w, Settings { religions: Some(on), ..Settings::default() }));
        });
    }
    let weak = Rc::downgrade(w);
    moon.connect_selected_notify(move |row| {
        // Holds the switches for as long as the page is there.
        let _ = &switches;
        let (Some(w), Some((days, _))) = (weak.upgrade(), MOONS.get(row.selected() as usize)) else { return };
        glib::spawn_future_local(save(&w, Settings { moon: Some((*days).into()), ..Settings::default() }));
    });
    Ok(())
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
