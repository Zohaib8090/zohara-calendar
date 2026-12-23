//! Lengths of time the way calendars write them, such as `PT1H` or `-P1D`.

use std::fmt;

use jiff::SignedDuration;

/// A length made of whole days, which follow the wall clock, and seconds,
/// which are exact. "One day before 09:00" is 09:00 the day before, even when
/// the clocks change in between.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    pub days: i32,
    pub seconds: i64,
}

/// No length in a calendar is longer than this. Larger numbers in a file are
/// a mistake or an attack, and refusing them keeps the arithmetic safe.
const MAX_DAYS: i64 = 366 * 1000;

impl Span {
    pub const ZERO: Span = Span { days: 0, seconds: 0 };

    pub const fn days(days: i32) -> Self {
        Span { days, seconds: 0 }
    }

    pub const fn hours(hours: i64) -> Self {
        Span { days: 0, seconds: hours * 3600 }
    }

    pub const fn minutes(minutes: i64) -> Self {
        Span { days: 0, seconds: minutes * 60 }
    }

    pub fn is_negative(self) -> bool {
        self.days < 0 || self.seconds < 0
    }

    pub(crate) fn exact(self) -> SignedDuration {
        SignedDuration::from_secs(self.seconds)
    }

    /// A rough length in seconds, never too short, for widening a search.
    pub(crate) fn at_most_seconds(self) -> i64 {
        // A wall-clock day can be longer than 24 hours when clocks change.
        i64::from(self.days).abs() * 90_000 + self.seconds.abs()
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (negative, rest) = match text.as_bytes().first()? {
            b'-' => (true, &text[1..]),
            b'+' => (false, &text[1..]),
            _ => (false, text),
        };
        let mut rest = rest.strip_prefix(['P', 'p'])?.chars().peekable();
        let (mut days, mut seconds) = (0i64, 0i64);
        let (mut in_time, mut any) = (false, false);
        while let Some(&c) = rest.peek() {
            if matches!(c, 'T' | 't') && !in_time {
                in_time = true;
                rest.next();
                continue;
            }
            let mut number: Option<i64> = None;
            while let Some(digit) = rest.peek().and_then(|c| c.to_digit(10)) {
                number = Some(number.unwrap_or(0).checked_mul(10)?.checked_add(digit.into())?);
                rest.next();
            }
            let (number, unit) = (number?, rest.next()?.to_ascii_uppercase());
            let (total, size) = match (in_time, unit) {
                (false, 'W') => (&mut days, 7),
                (false, 'D') => (&mut days, 1),
                (true, 'H') => (&mut seconds, 3600),
                (true, 'M') => (&mut seconds, 60),
                (true, 'S') => (&mut seconds, 1),
                _ => return None,
            };
            *total = total.checked_add(number.checked_mul(size)?)?;
            any = true;
        }
        if !any || days > MAX_DAYS || seconds > MAX_DAYS * 86_400 {
            return None;
        }
        let sign = if negative { -1 } else { 1 };
        Some(Span { days: (days * sign) as i32, seconds: seconds * sign })
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The format has one sign for the whole length. Mixed signs cannot
        // come from a file; fold them into seconds rather than lose the time.
        let (days, seconds) = if i64::from(self.days).signum() * self.seconds.signum() < 0 {
            (0, i64::from(self.days) * 86_400 + self.seconds)
        } else {
            (i64::from(self.days), self.seconds)
        };
        if days < 0 || seconds < 0 {
            f.write_str("-")?;
        }
        let (days, seconds) = (days.abs(), seconds.abs());
        f.write_str("P")?;
        if days > 0 {
            write!(f, "{days}D")?;
        }
        if seconds == 0 {
            return if days == 0 { f.write_str("T0S") } else { Ok(()) };
        }
        f.write_str("T")?;
        let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        if h > 0 {
            write!(f, "{h}H")?;
        }
        if m > 0 {
            write!(f, "{m}M")?;
        }
        if s > 0 {
            write!(f, "{s}S")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_lengths() {
        for (text, span, back) in [
            ("PT15M", Span::minutes(15), "PT15M"),
            ("-PT15M", Span::minutes(-15), "-PT15M"),
            ("-P1D", Span::days(-1), "-P1D"),
            ("P2W", Span::days(14), "P14D"),
            ("+P1DT2H3M4S", Span { days: 1, seconds: 7384 }, "P1DT2H3M4S"),
            ("-P0DT0H30M0S", Span::minutes(-30), "-PT30M"),
            ("PT0S", Span::ZERO, "PT0S"),
            ("PT90M", Span::minutes(90), "PT1H30M"),
        ] {
            assert_eq!(Span::parse(text), Some(span), "{text}");
            assert_eq!(span.to_string(), back);
            assert_eq!(Span::parse(back), Some(span));
        }
    }

    #[test]
    fn refuses_nonsense_and_overflow() {
        for text in
            ["", "P", "PT", "15M", "P1H", "PT1D", "PT-5M", "P99999999999999999999D", "P400000D", "PTT1H", "P1", "سلام"]
        {
            assert_eq!(Span::parse(text), None, "{text}");
        }
    }
}
