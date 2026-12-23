//! The lines and blocks an `.ics` file is made of.
//!
//! Every line is kept exactly as it was read. Only a line that somebody
//! changes is written anew, so whatever this program does not understand
//! leaves the way it came in.

use std::fmt::Write;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// The unfolded line.
    raw: String,
    name: String,
    params: Vec<(String, Vec<String>)>,
    /// Where the value starts in `raw`.
    value_at: usize,
}

impl Line {
    /// Reads `NAME;PARAM=a,"b":value`.
    pub fn parse(raw: &str) -> Option<Self> {
        let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        let name_end = raw.find([';', ':'])?;
        let name = &raw[..name_end];
        if name.is_empty() || !name.chars().all(is_name) {
            return None;
        }
        let mut params: Vec<(String, Vec<String>)> = Vec::new();
        let mut at = name_end;
        while raw.as_bytes()[at] == b';' {
            at += 1;
            let key_end = at + raw[at..].find(['=', ';', ':'])?;
            let mut values = Vec::new();
            let key = raw[at..key_end].to_ascii_uppercase();
            at = key_end;
            // A parameter with no "=" has no values; carry on with the next.
            if raw.as_bytes()[at] == b'=' {
                loop {
                    at += 1;
                    let end = if raw[at..].starts_with('"') {
                        let close = at + 1 + raw[at + 1..].find('"')?;
                        values.push(raw[at + 1..close].to_owned());
                        // Skip anything between the quote and the separator.
                        close + 1 + raw[close + 1..].find([',', ';', ':'])?
                    } else {
                        let end = at + raw[at..].find([',', ';', ':'])?;
                        values.push(raw[at..end].to_owned());
                        end
                    };
                    at = end;
                    if raw.as_bytes()[at] != b',' {
                        break;
                    }
                }
            }
            params.push((key, values));
        }
        Some(Line { name: name.to_ascii_uppercase(), params, value_at: at + 1, raw: raw.to_owned() })
    }

    /// A new line. `value` is written as it is, so text must be escaped first.
    pub fn new(name: &str, params: &[(&str, &str)], value: &str) -> Self {
        let mut raw = name.to_owned();
        for (key, value) in params {
            // Quotes and control characters cannot be written inside a
            // parameter at all.
            let value: String = value.chars().filter(|c| !c.is_control() && *c != '"').collect();
            if value.contains([',', ';', ':']) {
                let _ = write!(raw, ";{key}=\"{value}\"");
            } else {
                let _ = write!(raw, ";{key}={value}");
            }
        }
        raw.push(':');
        // A line break in here would start a new line of the file.
        raw.extend(value.chars().filter(|c| !matches!(c, '\r' | '\n')));
        Line::parse(&raw).expect("a line built from a valid name reads back")
    }

    pub fn text(name: &str, value: &str) -> Self {
        Line::new(name, &[], &escape(value))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn value(&self) -> &str {
        &self.raw[self.value_at..]
    }

    pub fn param(&self, key: &str) -> Option<&str> {
        let (_, values) = self.params.iter().find(|(k, _)| k == key)?;
        values.first().map(String::as_str)
    }

    pub fn is_value_type(&self, kind: &str) -> bool {
        self.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case(kind))
    }

    fn write(&self, out: &mut String) {
        // Lines are at most 75 bytes; the rest continues after a space, and a
        // letter is never cut in half.
        let mut room = 75;
        for c in self.raw.chars() {
            if c.len_utf8() > room {
                out.push_str("\r\n ");
                room = 74;
            }
            out.push(c);
            room -= c.len_utf8();
        }
        out.push_str("\r\n");
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Line(Line),
    Component(Component),
}

/// A block between `BEGIN:NAME` and `END:NAME`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
    pub name: String,
    pub items: Vec<Item>,
}

impl Component {
    pub fn new(name: &str) -> Self {
        Component { name: name.to_owned(), items: Vec::new() }
    }

    pub fn lines<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Line> {
        self.all_lines().filter(move |line| line.name() == name)
    }

    pub fn all_lines(&self) -> impl Iterator<Item = &Line> {
        self.items.iter().filter_map(|item| match item {
            Item::Line(line) => Some(line),
            Item::Component(_) => None,
        })
    }

    pub fn line(&self, name: &str) -> Option<&Line> {
        self.items.iter().find_map(|item| match item {
            Item::Line(line) if line.name() == name => Some(line),
            _ => None,
        })
    }

    pub fn components<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Component> {
        self.items.iter().filter_map(move |item| match item {
            Item::Component(inner) if inner.name == name => Some(inner),
            _ => None,
        })
    }

    /// Puts `new` where the first `name` line was and removes the others.
    pub fn replace(&mut self, name: &str, new: impl IntoIterator<Item = Line>) {
        let is_it = |item: &Item| matches!(item, Item::Line(line) if line.name() == name);
        self.swap(is_it, new.into_iter().map(Item::Line).collect());
    }

    pub fn replace_components(&mut self, name: &str, new: impl IntoIterator<Item = Component>) {
        let is_it = |item: &Item| matches!(item, Item::Component(inner) if inner.name == name);
        self.swap(is_it, new.into_iter().map(Item::Component).collect());
    }

    fn swap(&mut self, is_it: impl Fn(&Item) -> bool, new: Vec<Item>) {
        let first_block = |items: &[Item]| items.iter().position(|i| matches!(i, Item::Component(_)));
        let at = self.items.iter().position(&is_it).unwrap_or_else(|| match new.first() {
            // Properties come before blocks.
            Some(Item::Line(_)) => first_block(&self.items).unwrap_or(self.items.len()),
            _ => self.items.len(),
        });
        self.items.retain(|item| !is_it(item));
        self.items.splice(at..at, new);
    }

    pub fn write(&self, out: &mut String) {
        let _ = write!(out, "BEGIN:{}\r\n", self.name);
        for item in &self.items {
            match item {
                Item::Line(line) => line.write(out),
                Item::Component(inner) => inner.write(out),
            }
        }
        let _ = write!(out, "END:{}\r\n", self.name);
    }
}

/// Undoes the escapes of a text value and drops control characters.
pub fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) if !other.is_control() => out.push(other),
                _ => {}
            },
            '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '\\' | ',' | ';' => out.extend(['\\', c]),
            '\n' | '\r' => out.push_str("\\n"),
            '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Splits `a,b\,c` into its parts, still escaped.
pub fn split_list(value: &str) -> Vec<&str> {
    let (mut parts, mut start, mut escaped) = (Vec::new(), 0, false);
    for (at, c) in value.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            ',' => {
                parts.push(&value[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_line_with_quoted_parameters() {
        let line = Line::parse("ATTENDEE;CN=\"Khan; A: B\";X-L=a,\"b,c\":mailto:a@b.example").unwrap();
        assert_eq!((line.name(), line.value()), ("ATTENDEE", "mailto:a@b.example"));
        assert_eq!(line.param("CN"), Some("Khan; A: B"));
        assert_eq!(line.params[1].1, ["a", "b,c"]);
    }

    #[test]
    fn refuses_lines_that_are_not_lines() {
        for bad in ["", ":", "no separator", ":x", "A B:x", "A;B", "A;B=\"x:y", "سلام:x"] {
            assert_eq!(Line::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_value_cannot_smuggle_in_another_line() {
        let line = Line::new("X-A", &[("TZID", "a\"\r\nATTACH:b")], "c\r\nEND:VEVENT");
        assert!(!line.raw.contains(['\r', '\n']));
        assert_eq!(Line::text("SUMMARY", "a\r\nEND:VEVENT").value(), "a\\nEND:VEVENT");
    }

    #[test]
    fn text_survives_escaping() {
        let text = "سلام, دنیا; a\\b\nnext 🎉";
        assert_eq!(unescape(&escape(text)), text);
        assert_eq!(split_list(r"A,B\,C,"), ["A", r"B\,C", ""]);
    }

    #[test]
    fn long_lines_fold_between_letters() {
        let line = Line::text("SUMMARY", &"ہفتہ وار ملاقات 🎉 ".repeat(20));
        let mut out = String::new();
        line.write(&mut out);
        assert!(out.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(out.replace("\r\n ", "").trim_end_matches("\r\n"), line.raw);
    }
}
