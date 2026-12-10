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
        let (mut years, mut months, mut days) = (0, 0, 0);
        let items = Self::tokenize(
            pattern,
            |part, padded| match part {
                0 => {
                    years += 1;
                    Item::Year
                }
                1 => {
                    months += 1;
                    Item::Month { padded }
                }
                _ => {
                    days += 1;
                    Item::Day { padded }
                }
            },
            |text, items| items.extend(text.chars().map(Item::Literal)),
            || Item::Percent,
        )?;
        (!parsing || (years, months, days) == (1, 1, 1)).then_some(Self(items))
    }

    /// Tokenize using the caller's field and percent constructors and literal appender.
    /// Field indices are year, month, day. WASM emits each literal run as one data entry.
    #[doc(hidden)]
    pub fn tokenize<'a, T>(
        mut pattern: &'a str,
        mut field: impl FnMut(usize, bool) -> T,
        mut literal: impl FnMut(&'a str, &mut Vec<T>),
        mut percent: impl FnMut() -> T,
    ) -> Option<Vec<T>> {
        let mut items = Vec::new();
        while !pattern.is_empty() {
            let literal_len = pattern.find('%').unwrap_or(pattern.len());
            if literal_len != 0 {
                let (text, rest) = pattern.split_at(literal_len);
                literal(text, &mut items);
                pattern = rest;
                continue;
            }
            let (item, len) = match pattern.as_bytes() {
                [b'%', b'Y', ..] => (field(0, true), 2),
                [b'%', b'm', ..] => (field(1, true), 2),
                [b'%', b'd', ..] => (field(2, true), 2),
                [b'%', b'-', b'm', ..] => (field(1, false), 3),
                [b'%', b'-', b'd', ..] => (field(2, false), 3),
                [b'%', b'%', ..] => (percent(), 2),
                _ => return None,
            };
            items.push(item);
            pattern = pattern.get(len..)?;
        }
        Some(items)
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
