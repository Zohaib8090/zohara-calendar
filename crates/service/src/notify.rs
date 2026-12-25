//! Pop-ups, through the notification service that every desktop has.

use std::collections::HashMap;

use zbus::proxy;
use zbus::zvariant::Value;

#[proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications",
    gen_blocking = false
)]
pub trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;
    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String);
    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32);
}

/// One pop-up. It stays until it is answered.
pub struct Popup<'a> {
    pub title: &'a str,
    pub body: &'a str,
    /// A name for the program and a label for the person, in turns.
    pub buttons: &'a [&'a str],
    pub sound: bool,
}

/// Shows a pop-up and gives its number.
pub async fn show(bus: &NotificationsProxy<'_>, popup: &Popup<'_>) -> zbus::Result<u32> {
    let mut hints = HashMap::from([
        // Critical pop-ups are the only ones that desktops leave open.
        ("urgency", Value::U8(2)),
        ("desktop-entry", Value::from("os.zohara.Calendar")),
        ("category", Value::from("x-zohara.calendar")),
    ]);
    if popup.sound {
        hints.insert("sound-name", Value::from("alarm-clock-elapsed"));
    } else {
        hints.insert("suppress-sound", Value::Bool(true));
    }
    let body = escape(popup.body);
    bus.notify("Calendar", 0, "os.zohara.Calendar", popup.title, &body, popup.buttons, hints, 0).await
}

/// The body may hold markup, so the words of an event have to be made plain.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    #[test]
    fn words_are_not_markup() {
        assert_eq!(super::escape("<a href='x'>A & B</a>"), "&lt;a href='x'&gt;A &amp; B&lt;/a&gt;");
    }
}
