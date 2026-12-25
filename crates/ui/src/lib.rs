//! The shared look of Zohara OS apps.
//!
//! Settings writes one file, `~/.config/zohara/theme.json`, with the accent
//! colour and light or dark. [`apply`] gives an app those colours and the
//! common sizes, and follows the file while the app is open.

use std::cell::RefCell;
use std::path::PathBuf;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde::Deserialize;

const STYLE: &str = include_str!("style.css");

/// The accent colours that Settings offers. Dark text is readable on each.
pub const ACCENTS: [(&str, &str); 6] = [
    ("Blue", "#4c8dff"),
    ("Teal", "#3fb8af"),
    ("Green", "#5fbf6a"),
    ("Amber", "#e0a84b"),
    ("Coral", "#f0806a"),
    ("Violet", "#a98bf0"),
];

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct Theme {
    pub accent: String,
    pub background: String,
    /// `system`, `dark`, `light` or `custom`.
    pub mode: String,
}

impl Default for Theme {
    fn default() -> Self {
        Theme { accent: "#4c8dff".into(), background: "#1a1a1e".into(), mode: "system".into() }
    }
}

impl Theme {
    fn path() -> PathBuf {
        glib::user_config_dir().join("zohara").join("theme.json")
    }

    pub fn load() -> Self {
        let text = std::fs::read_to_string(Self::path()).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// The colours, as the style sheet names them.
    fn css(&self, system_is_dark: bool) -> String {
        let usual = Theme::default();
        let accent = Color::parse(&self.accent).or(Color::parse(&usual.accent)).unwrap_or(Color(76, 141, 255));
        let (dark, light) = (Color(0x1a, 0x1a, 0x1e), Color(0xf3, 0xf3, 0xf6));
        let background = match self.mode.as_str() {
            "dark" => dark,
            "light" => light,
            "custom" => Color::parse(&self.background).unwrap_or(dark),
            _ if system_is_dark => dark,
            _ => light,
        };
        let text = background.text_on();
        let on_accent = accent.text_on();
        let raised =
            if background.is_dark() { background.towards(Color(255, 255, 255), 0.08) } else { Color(255, 255, 255) };
        let link = accent.readable_on(background);
        // The accent as a line of text has to stand out from the page.
        let card =
            if background.is_dark() { background.towards(Color(255, 255, 255), 0.05) } else { Color(255, 255, 255) };
        // Newer versions of the toolkit go by these, older ones do not know them.
        let variables = if gtk::minor_version() < 16 {
            String::new()
        } else {
            format!(
                ":root {{ --accent-bg-color: {accent}; --accent-fg-color: {on_accent}; --accent-color: {link}; \
                 --window-bg-color: {background}; --window-fg-color: {text}; --view-bg-color: {raised}; \
                 --view-fg-color: {text}; --dialog-bg-color: {background}; --dialog-fg-color: {text}; \
                 --popover-bg-color: {raised}; --popover-fg-color: {text}; --card-bg-color: {card}; \
                 --card-fg-color: {text}; --headerbar-bg-color: {background}; --headerbar-fg-color: {text}; \
                 --sidebar-bg-color: {background}; --sidebar-fg-color: {text}; }}\n"
            )
        };
        let colors = format!(
            "@define-color z_accent {accent};\n@define-color z_on_accent {on_accent};\n\
             @define-color z_background {background};\n@define-color z_raised {raised};\n@define-color z_text {text};\n\
             @define-color accent_bg_color {accent};\n@define-color accent_fg_color {on_accent};\n\
             @define-color accent_color {link};\n\
             @define-color window_bg_color {background};\n@define-color window_fg_color {text};\n\
             @define-color view_bg_color {raised};\n@define-color view_fg_color {text};\n\
             @define-color dialog_bg_color {background};\n@define-color dialog_fg_color {text};\n\
             @define-color popover_bg_color {raised};\n@define-color popover_fg_color {text};\n\
             @define-color card_bg_color {card};\n@define-color card_fg_color {text};\n",
        );
        colors + &variables
    }

    fn scheme(&self) -> adw::ColorScheme {
        match self.mode.as_str() {
            "dark" => adw::ColorScheme::ForceDark,
            "light" => adw::ColorScheme::ForceLight,
            "custom" if Color::parse(&self.background).is_some_and(|c| !c.is_dark()) => adw::ColorScheme::ForceLight,
            "custom" => adw::ColorScheme::ForceDark,
            _ => adw::ColorScheme::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u8, pub u8, pub u8);

impl std::fmt::Display for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

impl Color {
    /// `#rrggbb` or `#rgb`, and nothing else.
    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.trim().strip_prefix('#')?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let part = |from: usize, len: usize| u8::from_str_radix(&digits[from..from + len], 16).ok();
        match digits.len() {
            6 => Some(Color(part(0, 2)?, part(2, 2)?, part(4, 2)?)),
            3 => Some(Color(part(0, 1)? * 17, part(1, 1)? * 17, part(2, 1)? * 17)),
            _ => None,
        }
    }

    /// How bright it looks, from 0 to 1, as WCAG measures it.
    fn luminance(self) -> f64 {
        let part = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(self.0) + 0.7152 * part(self.1) + 0.0722 * part(self.2)
    }

    /// From 1, the same, to 21, black on white. Small text needs 4.5.
    pub fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    pub fn is_dark(self) -> bool {
        self.contrast(Color(255, 255, 255)) >= self.contrast(Color(0, 0, 0))
    }

    /// Dark or white text, whichever reads better on this.
    pub fn text_on(self) -> Self {
        let (dark, white) = (Color(0x16, 0x16, 0x1a), Color(255, 255, 255));
        if self.contrast(dark) >= self.contrast(white) { dark } else { white }
    }

    fn towards(self, other: Self, share: f64) -> Self {
        let mix = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * share).round() as u8;
        Color(mix(self.0, other.0), mix(self.1, other.1), mix(self.2, other.2))
    }

    /// This colour, made lighter or darker until it can be read on `page`.
    pub fn readable_on(self, page: Self) -> Self {
        let end = page.text_on();
        (0..=10).map(|step| self.towards(end, f64::from(step) / 10.0)).find(|c| c.contrast(page) >= 4.5).unwrap_or(end)
    }
}

thread_local! {
    static COLORS: RefCell<Option<(gtk::CssProvider, gio::FileMonitor)>> = const { RefCell::new(None) };
}

/// Gives every window of this app the shared look. Call it once, at startup.
pub fn apply() {
    let Some(display) = gdk::Display::default() else { return };
    let colors = gtk::CssProvider::new();
    let style = gtk::CssProvider::new();
    style.load_from_string(STYLE);
    let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
    // The person's own style sheet still comes after these.
    gtk::style_context_add_provider_for_display(&display, &colors, priority + 1);
    gtk::style_context_add_provider_for_display(&display, &style, priority + 2);

    let manager = adw::StyleManager::default();
    let refresh = {
        let (colors, manager) = (colors.clone(), manager.clone());
        move || {
            let theme = Theme::load();
            manager.set_color_scheme(theme.scheme());
            colors.load_from_string(&theme.css(manager.is_dark()));
        }
    };
    refresh();
    manager.connect_dark_notify({
        let colors = colors.clone();
        move |manager| colors.load_from_string(&Theme::load().css(manager.is_dark()))
    });
    let file = gio::File::for_path(Theme::path());
    if let Ok(monitor) = file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
        monitor.connect_changed(move |_, _, _, _| refresh());
        COLORS.with(|kept| kept.replace(Some((colors, monitor))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_can_be_read_on_every_accent() {
        for (name, accent) in ACCENTS {
            let color = Color::parse(accent).unwrap();
            assert!(color.contrast(color.text_on()) >= 4.5, "{name}");
            for page in ["#1a1a1e", "#f3f3f6", "#ffffff", "#000000"] {
                let page = Color::parse(page).unwrap();
                assert!(color.readable_on(page).contrast(page) >= 4.5, "{name} on {page}");
            }
        }
    }

    #[test]
    fn only_colours_are_colours() {
        assert_eq!(Color::parse("#4c8dff"), Some(Color(76, 141, 255)));
        assert_eq!(Color::parse("#fff"), Some(Color(255, 255, 255)));
        for bad in ["", "#", "red", "#12345", "#gggggg", "#é00000", "#123456; }"] {
            assert_eq!(Color::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_broken_theme_file_is_the_usual_theme() {
        let theme: Theme = serde_json::from_str(r##"{"accent": "#112233", "future": 1}"##).unwrap();
        assert_eq!((theme.accent.as_str(), theme.mode.as_str()), ("#112233", "system"));
        assert!(Theme { accent: "nonsense".into(), ..Theme::default() }.css(true).contains("z_accent #4c8dff"));
    }
}
