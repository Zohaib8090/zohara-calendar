//! Writes events as a calendar file, which is how they reach the service.

use std::fmt::Write;

/// Control characters would break the line; the standard has no way for them.
pub fn words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

#[derive(Default)]
pub struct File {
    text: String,
}

impl File {
    pub fn new() -> Self {
        File { text: "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Zohara//Calendar//EN\r\n".into() }
    }

    /// A line whose value is exactly this. A line break in it is left out, so
    /// that nothing can add a line of its own.
    pub fn raw(&mut self, line: &str) {
        self.text.extend(line.chars().filter(|c| !c.is_control()));
        self.text.push_str("\r\n");
    }

    pub fn words(&mut self, name: &str, value: &str) {
        if !value.is_empty() {
            let _ = write!(self.text, "{name}:{}\r\n", words(value));
        }
    }

    pub fn link(&mut self, value: &str) {
        if value.starts_with("https://") {
            self.raw(&format!("URL:{value}"));
        }
    }

    /// Tells the person this many minutes before.
    pub fn reminder(&mut self, minutes: i64) {
        self.raw("BEGIN:VALARM");
        self.raw("ACTION:DISPLAY");
        self.raw(&format!("TRIGGER:-PT{}M", minutes.clamp(0, 60 * 24 * 60)));
        self.raw("END:VALARM");
    }

    pub fn done(mut self) -> Vec<u8> {
        self.raw("END:VCALENDAR");
        self.text.into_bytes()
    }
}

/// Google keeps notes as a web page when they were pasted from one.
pub fn without_tags(text: &str) -> String {
    let looks_like_a_page =
        ["<br", "<p>", "<p ", "<a ", "<b>", "<ul", "<ol", "<li", "<span", "<div", "<html", "<i>", "<u>"];
    let lower = text.to_ascii_lowercase();
    if !looks_like_a_page.iter().any(|tag| lower.contains(tag)) {
        return text.to_owned();
    }
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            rest = &rest[start..];
            break;
        };
        let tag = rest[start + 1..start + end].to_ascii_lowercase();
        let name = tag.trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
        match name {
            "br" => out.push('\n'),
            "li" if !tag.starts_with('/') => out.push_str("\n• "),
            "p" | "div" | "ul" | "ol" if tag.starts_with('/') => out.push('\n'),
            _ => {}
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    for (code, letter) in
        [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")]
    {
        out = out.replace(code, letter);
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_can_add_a_line() {
        let mut file = File::new();
        file.words("SUMMARY", "a\r\nEND:VEVENT\u{1}; b, c\\");
        file.raw("RRULE:FREQ=DAILY\r\nEND:VEVENT");
        file.link("javascript:alert(1)");
        let text = String::from_utf8(file.done()).unwrap();
        assert!(text.contains("SUMMARY:a\\nEND:VEVENT\\; b\\, c\\\\\r\n"));
        assert!(text.contains("RRULE:FREQ=DAILYEND:VEVENT\r\n"));
        assert!(!text.contains("javascript"));
    }

    #[test]
    fn pages_become_words() {
        let page = "Hello<br>there &amp; <a href=\"https://x\">here</a><ul><li>one</li><li>two</li></ul>";
        assert_eq!(without_tags(page), "Hello\nthere & here\n• one\n• two");
        assert_eq!(without_tags("a < b & c > d"), "a < b & c > d");
        assert_eq!(without_tags("<br>x <never"), "x <never");
    }
}
