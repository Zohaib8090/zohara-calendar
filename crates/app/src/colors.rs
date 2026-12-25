//! A style class for every colour that a calendar or an event has.

use std::cell::RefCell;
use std::collections::BTreeSet;

use gtk::prelude::*;
use zohara_ui::Color;

pub const USUAL: &str = "#4c8dff";

#[derive(Default)]
struct Known {
    colors: BTreeSet<String>,
    provider: Option<gtk::CssProvider>,
}

thread_local! {
    static KNOWN: RefCell<Known> = RefCell::default();
}

/// The class of this colour. With `fill` it is the background, with text that
/// can be read on it; with `outline` it is the border; with `mark` a square.
pub fn class(color: &str) -> String {
    let color = Color::parse(color).or(Color::parse(USUAL)).unwrap_or(Color(76, 141, 255));
    let name = format!("c{:02x}{:02x}{:02x}", color.0, color.1, color.2);
    KNOWN.with_borrow_mut(|known| {
        if !known.colors.insert(name.clone()) {
            return;
        }
        let provider = known.provider.get_or_insert_with(|| {
            let provider = gtk::CssProvider::new();
            if let Some(display) = gtk::gdk::Display::default() {
                let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 4;
                gtk::style_context_add_provider_for_display(&display, &provider, priority);
            }
            provider
        });
        let css: String = known.colors.iter().map(|name| rules(name)).collect();
        provider.load_from_string(&css);
    });
    name
}

fn rules(name: &str) -> String {
    let color = Color::parse(&format!("#{}", &name[1..])).unwrap_or(Color(76, 141, 255));
    let on = color.text_on();
    format!(
        ".{name}.fill {{ background-color: {color}; color: {on}; }}\n\
         .{name}.fill.over {{ background-color: mix({color}, @z_background, 0.55); color: @z_text; opacity: 1; }}\n\
         .{name}.season {{ background-color: alpha({color}, 0.34); color: @z_text; }}\n\
         .{name}.season-days {{ background-color: alpha({color}, 0.07); }}\n\
         .{name}.outline {{ box-shadow: inset 0 0 0 2px {color}; }}\n\
         .{name}.mark {{ background-color: {color}; }}\n\
         .{name}.mark.hollow {{ background-color: transparent; box-shadow: inset 0 0 0 2px {color}; }}\n\
         .{name} check:checked {{ background-color: {color}; color: {on}; }}\n\
         .{name} check {{ box-shadow: inset 0 0 0 2px {color}; }}\n"
    )
}

/// A small square of the colour.
pub fn mark(color: &str, size: i32) -> gtk::Box {
    let mark = gtk::Box::builder().width_request(size).height_request(size).build();
    mark.set_valign(gtk::Align::Center);
    mark.set_halign(gtk::Align::Center);
    mark.set_css_classes(&["mark", &class(color)]);
    mark
}

/// A row of colours to choose from. The first one, if `none` has a name, is no
/// colour of its own.
pub fn picker(now: &str, none: Option<&str>, chosen: impl Fn(&str) + Clone + 'static) -> gtk::Box {
    let row = gtk::Box::builder().spacing(4).valign(gtk::Align::Center).build();
    let mut colors: Vec<(String, String)> =
        zohara_ui::ACCENTS.iter().map(|(name, color)| ((*name).to_owned(), (*color).to_owned())).collect();
    if !now.is_empty() && !colors.iter().any(|(_, color)| color.eq_ignore_ascii_case(now)) {
        colors.push(("Its colour now".into(), now.to_owned()));
    }
    if let Some(none) = none {
        colors.insert(0, (none.to_owned(), String::new()));
    }
    let mut group: Option<gtk::ToggleButton> = None;
    for (name, color) in colors {
        let button = gtk::ToggleButton::builder().tooltip_text(&name).css_classes(["flat", "swatch"]).build();
        if color.is_empty() {
            button.set_label(&name);
            button.add_css_class("words");
        } else {
            button.set_child(Some(&mark(&color, 16)));
        }
        button.update_property(&[gtk::accessible::Property::Label(&name)]);
        button.set_group(group.as_ref());
        button.set_active(color.eq_ignore_ascii_case(now));
        let chosen = chosen.clone();
        button.connect_toggled(move |button| {
            if button.is_active() {
                chosen(&color);
            }
        });
        group.get_or_insert(button.clone());
        row.append(&button);
    }
    row
}
