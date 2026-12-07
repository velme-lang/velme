//! Numeric Date patterns (R-BLT-39, D-247).

use std::fmt::Write;

use crate::Date;
use crate::date::digits;

/// A checked literal pattern for a Date builtin (R-BLT-39).
pub struct DatePattern(Vec<Item>);

#[derive(Clone, Copy)]
enum Item {
    Year,
    Month { padded: bool },
    Day { padded: bool },
    Percent,
    Literal(char),
}

impl DatePattern {
    /// Help shared by source and IR type diagnostics (R-BLT-39).
    pub const HELP: &str = "use %Y, %m, %d, %-m, %-d, %% and literal characters (at most 64 bytes); parse_date needs one year, month and day";

    /// Check the directives, and for parsing require every calendar field exactly once (D-247).
    pub fn new(pattern: &str, parsing: bool) -> Option<Self> {
        if pattern.len() > 64 {
            return None;
        }
        let mut chars = pattern.chars();
        let mut items = Vec::new();
        let (mut years, mut months, mut days) = (0, 0, 0);
        while let Some(ch) = chars.next() {
            let item = if ch == '%' {
                match chars.next()? {
                    'Y' => Item::Year,
                    'm' => Item::Month { padded: true },
                    'd' => Item::Day { padded: true },
                    '%' => Item::Percent,
                    '-' => match chars.next()? {
                        'm' => Item::Month { padded: false },
                        'd' => Item::Day { padded: false },
                        _ => return None,
                    },
                    _ => return None,
                }
            } else {
                Item::Literal(ch)
            };
            match item {
                Item::Year => years += 1,
                Item::Month { .. } => months += 1,
                Item::Day { .. } => days += 1,
                Item::Literal(_) | Item::Percent => {}
            }
            items.push(item);
        }
        (!parsing || (years, months, days) == (1, 1, 1)).then_some(Self(items))
    }

    pub(crate) fn parse_date(&self, text: &str) -> Option<Date> {
        read(&self.0, text, (0, 0, 0))
    }

    pub(crate) fn format_len(&self, date: Date) -> usize {
        let (_, month, day) = date.parts();
        self.0
            .iter()
            .map(|item| match item {
                Item::Year => 4,
                Item::Month { padded } => 1 + usize::from(*padded || month >= 10),
                Item::Day { padded } => 1 + usize::from(*padded || day >= 10),
                Item::Percent => 1,
                Item::Literal(ch) => ch.len_utf8(),
            })
            .sum()
    }

    pub(crate) fn format_date(&self, date: Date, length: usize) -> String {
        let (year, month, day) = date.parts();
        let mut text = String::with_capacity(length);
        for item in &self.0 {
            match item {
                Item::Year => {
                    let _ = write!(text, "{year:04}");
                }
                Item::Month { padded } => {
                    let _ = write!(text, "{month:0width$}", width = if *padded { 2 } else { 1 });
                }
                Item::Day { padded } => {
                    let _ = write!(text, "{day:0width$}", width = if *padded { 2 } else { 1 });
                }
                Item::Percent => text.push('%'),
                Item::Literal(ch) => text.push(*ch),
            }
        }
        text
    }
}

fn read(items: &[Item], text: &str, parts: (i32, i32, i32)) -> Option<Date> {
    let Some((item, rest)) = items.split_first() else {
        return text
            .is_empty()
            .then(|| Date::from_parts(parts.0, parts.1, parts.2).ok())
            .flatten();
    };
    match item {
        Item::Literal(ch) => read(rest, text.strip_prefix(*ch)?, parts),
        Item::Percent => read(rest, text.strip_prefix('%')?, parts),
        Item::Year => {
            let (number, text) = text.split_at_checked(4)?;
            read(rest, text, (digits(number.as_bytes())?, parts.1, parts.2))
        }
        Item::Month { .. } | Item::Day { .. } => {
            let read_width = |width| {
                let (number, text) = text.split_at_checked(width)?;
                let number = digits(number.as_bytes())?;
                let parts = match item {
                    Item::Month { .. } => (parts.0, number, parts.2),
                    _ => (parts.0, parts.1, number),
                };
                read(rest, text, parts)
            };
            // A literal digit can follow an unpadded field. Try the shorter field only if the whole match fails.
            read_width(2).or_else(|| {
                matches!(rest.first(), None | Some(Item::Literal(_)))
                    .then(|| read_width(1))
                    .flatten()
            })
        }
    }
}
