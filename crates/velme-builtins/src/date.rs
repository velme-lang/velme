//! Calendar day values and the shared source and JSON format (R-TYP-35–37).

use std::fmt;

use crate::{ArithmeticOp, Error, Function, Number};

/// A proleptic Gregorian day, stored as the day number since 1970-01-01 (R-TYP-35).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(i32);

/// Why a source or JSON string is not a Date (R-TYP-36).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateError {
    /// The text does not have the required ASCII shape.
    Format,
    /// The year is zero.
    Year,
    /// The month is outside 1–12.
    Month,
    /// The day is outside the given month's range.
    Day {
        /// The year as written.
        year: i32,
        /// The name of the month.
        month: &'static str,
        /// The number of days in that month.
        days: i32,
    },
}

impl fmt::Display for DateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format => f.write_str("write it as YYYY-MM-DD using ASCII digits"),
            Self::Year => f.write_str("the year must be from 0001 to 9999"),
            Self::Month => f.write_str("the month must be from 01 to 12"),
            Self::Day { year, month, days } => write!(f, "{month} {year} has {days} days"),
        }
    }
}

const MONTHS: [(&str, i32); 12] = [
    ("January", 31),
    ("February", 28),
    ("March", 31),
    ("April", 30),
    ("May", 31),
    ("June", 30),
    ("July", 31),
    ("August", 31),
    ("September", 30),
    ("October", 31),
    ("November", 30),
    ("December", 31),
];

impl Date {
    /// Read exactly `YYYY-MM-DD` (R-TYP-36).
    pub fn parse(text: &str) -> Result<Self, DateError> {
        let [y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2] = *text.as_bytes() else {
            return Err(DateError::Format);
        };
        let year = digits(&[y1, y2, y3, y4]).ok_or(DateError::Format)?;
        let month = digits(&[m1, m2]).ok_or(DateError::Format)?;
        let day = digits(&[d1, d2]).ok_or(DateError::Format)?;
        Self::from_parts(year, month, day)
    }

    pub(crate) fn from_parts(year: i32, month: i32, day: i32) -> Result<Self, DateError> {
        if !(1..=9999).contains(&year) {
            return Err(DateError::Year);
        }
        let index = usize::try_from(i64::from(month) - 1).map_err(|_| DateError::Month)?;
        let &(name, days) = MONTHS.get(index).ok_or(DateError::Month)?;
        let days = month_length(year, month, days);
        if !(1..=days).contains(&day) {
            return Err(DateError::Day {
                year,
                month: name,
                days,
            });
        }
        Ok(Self(days_from_civil(year, month, day)))
    }

    /// The first supported day number, 0001-01-01 (R-TYP-35).
    pub const MIN_DAY: i32 = -719_162;
    /// The last supported day number, 9999-12-31 (R-TYP-35).
    pub const MAX_DAY: i32 = 2_932_896;

    /// Construct a Date from a day number if it is within R-TYP-35's range.
    pub fn from_day_number(day: i64) -> Option<Self> {
        (i64::from(Self::MIN_DAY)..=i64::from(Self::MAX_DAY))
            .contains(&day)
            .then_some(Self(day as i32))
    }

    /// The UTC day of an epoch millisecond reading (R-BLT-38).
    pub fn from_epoch_ms(ms: i64) -> Option<Self> {
        Self::from_day_number(ms.div_euclid(86_400_000))
    }

    /// The UTC date of a Number clock reading, including fractional milliseconds (R-BLT-38).
    pub fn from_clock_ms(ms: crate::Number) -> Option<Self> {
        Self::from_epoch_ms(ms.floor().to_i64()?)
    }

    /// Days since 1970-01-01 (R-TYP-35).
    pub fn day_number(self) -> i32 {
        self.0
    }

    /// Calendar year, month and day (R-TYP-35).
    pub fn parts(self) -> (i32, i32, i32) {
        let days = self.0 + 719_468;
        let era = days.div_euclid(146_097);
        let day_of_era = days.rem_euclid(146_097);
        let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let march_month = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * march_month + 2) / 5 + 1;
        let month = (march_month + 2) % 12 + 1;
        let year = year_of_era + era * 400 + i32::from(month <= 2);
        (year, month, day)
    }

    pub(crate) fn end_of_month(self) -> Self {
        let (year, month, _) = self.parts();
        Self(days_from_civil(year, month, days_in_month(year, month)))
    }
}

pub(crate) fn digits(bytes: &[u8]) -> Option<i32> {
    bytes.iter().try_fold(0, |number, digit| {
        digit.is_ascii_digit().then(|| 10 * number + i32::from(digit - b'0'))
    })
}

pub(crate) fn days_in_month(year: i32, month: i32) -> i32 {
    MONTHS
        .get((month - 1) as usize)
        .map_or(0, |&(_, days)| month_length(year, month, days))
}

fn month_length(year: i32, month: i32, days: i32) -> i32 {
    let leap = month == 2 && year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    days + i32::from(leap)
}

// R-BLT-37. Move January and February to the end of the preceding year.
fn days_from_civil(year: i32, month: i32, day: i32) -> i32 {
    let year = year - i32::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let march_month = (month + 9) % 12;
    let day_of_year = (153 * march_month + 2) / 5 + day - 1;
    let day_of_era = 365 * year_of_era + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = self.parts();
        write!(f, "{year:04}-{month:02}-{day:02}")
    }
}

pub(crate) fn construct(year: Number, month: Number, day: Number) -> Result<Date, Error> {
    let year = whole(year, "year", "date")?;
    let Some(year) = year.to_i64().filter(|year| (1..=9999).contains(year)) else {
        return Err(Error::arithmetic(DateError::Year.to_string()));
    };
    let month = whole(month, "month", "date")?;
    let Some(month) = month.to_i64().filter(|month| (1..=12).contains(month)) else {
        return Err(Error::arithmetic(DateError::Month.to_string()));
    };
    let day = whole(day, "day", "date")?;
    Date::from_parts(
        year as i32,
        month as i32,
        day.to_i64().and_then(|n| i32::try_from(n).ok()).unwrap_or(0),
    )
    .map_err(|error| {
        Error::arithmetic(ArithmeticOp::with_operands(
            [("", format!("{year:04}-{month:02}-{day:0>2}"))],
            &format!(" isn't a date: {error}"),
        ))
    })
}

fn whole(value: Number, part: &str, name: &str) -> Result<Number, Error> {
    if value.is_integer() {
        Ok(value)
    } else {
        Err(Error::arithmetic(ArithmeticOp::with_operands(
            [("use ", value.to_string())],
            &format!(" as the {part} in `{name}` (it must be a whole number)"),
        )))
    }
}

pub(crate) fn shift(function: Function, date: Date, amount: Number) -> Result<Date, Error> {
    let (name, span) = match function {
        Function::AddDays => ("add_days", i64::from(Date::MAX_DAY - Date::MIN_DAY)),
        Function::AddMonths => ("add_months", 9999 * 12 - 1),
        Function::AddYears => ("add_years", 9998),
        _ => return Err(Error::Internal),
    };
    let amount = whole(amount, "offset", name)?;
    let out_of_range = || {
        Error::arithmetic(if amount < Number::from(0_i64) {
            "the date would be before 0001-01-01".to_owned()
        } else {
            "the date would be after 9999-12-31".to_owned()
        })
    };
    let n = amount
        .to_i64()
        .filter(|n| (-span..=span).contains(n))
        .ok_or_else(out_of_range)?;
    if function == Function::AddDays {
        return Date::from_day_number(i64::from(date.day_number()) + n).ok_or_else(out_of_range);
    }
    let (year, month, day) = date.parts();
    let month_offset = if function == Function::AddYears { 12 * n } else { n };
    let target = 12 * i64::from(year) + i64::from(month - 1) + month_offset;
    let year = target.div_euclid(12) as i32;
    if !(1..=9999).contains(&year) {
        return Err(out_of_range());
    }
    let month = target.rem_euclid(12) as i32 + 1;
    Date::from_parts(year, month, day.min(days_in_month(year, month))).map_err(|_| Error::Internal)
}

pub(crate) fn between(function: Function, a: Date, b: Date) -> Number {
    if function == Function::DaysBetween {
        return Number::from(i64::from(b.day_number() - a.day_number()));
    }
    let (ay, am, ad) = a.parts();
    let (by, bm, bd) = b.parts();
    let months = (by - ay) * 12 + bm - am;
    let whole_months = months - i32::from(months > 0 && bd < ad) + i32::from(months < 0 && bd > ad);
    Number::from(i64::from(match function {
        Function::YearsBetween => whole_months / 12,
        _ => whole_months,
    }))
}

#[cfg(test)]
mod tests {
    use super::Date;

    #[test]
    fn every_supported_day_round_trips() {
        assert_eq!(Date::parse("1970-01-01"), Ok(Date(0)));
        assert_eq!(Date(-719_162).to_string(), "0001-01-01");
        assert_eq!(Date(2_932_896).to_string(), "9999-12-31");
        for day in -719_162..=2_932_896 {
            let date = Date(day);
            assert_eq!(Date::parse(&date.to_string()), Ok(date));
        }
    }
}

#[cfg(test)]
mod builtin_tests {
    use super::*;
    use crate::Value;
    use velme_diagnostics::Code;

    fn date(text: &str) -> Value {
        Value::Date(Date::parse(text).expect("test date"))
    }

    fn n(text: &str) -> Value {
        Number::parse(text).expect("test number").into()
    }

    fn call(f: Function, args: &[Value]) -> crate::Output {
        f.call(args, 1_000, 1_000).expect("builtin result")
    }

    fn error(f: Function, args: &[Value], expected: &str) {
        let e = f.call(args, 100, 100).expect_err("bad date");
        assert_eq!(e.code(), Code::ArithmeticError);
        assert!(matches!(e, Error::Arithmetic { op } if op.as_str().contains(expected)));
    }

    #[test]
    fn day_numbers_and_millisecond_readings_stay_within_the_date_range() {
        for (number, text) in [(Date::MIN_DAY, "0001-01-01"), (Date::MAX_DAY, "9999-12-31")] {
            assert_eq!(Date::from_day_number(i64::from(number)), Date::parse(text).ok());
        }
        assert_eq!(Date::from_day_number(i64::MIN), None);
        assert_eq!(Date::from_day_number(i64::MAX), None);
        assert_eq!(Date::from_epoch_ms(-1), Date::parse("1969-12-31").ok());
        assert_eq!(Date::from_epoch_ms(253_402_300_800_000), None);
    }

    #[test]
    fn ac_blt_46_date_checks_each_component_in_order() {
        assert_eq!(
            call(Function::Date, &[n("2024"), n("2"), n("29")]).value,
            date("2024-02-29")
        );
        for (y, m, d, expected) in [
            ("2026", "2", "29", "February 2026 has 28 days"),
            ("0", "1", "1", "year"),
            ("10000", "1", "1", "year"),
            ("2026", "13", "1", "month"),
            ("2026", "1", "0", "January 2026 has 31 days"),
            ("2026.5", "1", "1", "whole number"),
            ("0", "13", "32", "year"),
            ("2026", "13", "1.5", "month"),
        ] {
            error(Function::Date, &[n(y), n(m), n(d)], expected);
        }
    }

    #[test]
    fn ac_blt_47_parse_date_is_strict_and_meters_untrimmed_text() {
        let padded = format!("{}2026-03-20 ", " ".repeat(64));
        let parsed = call(Function::ParseDate, &[Value::text(&padded)]);
        assert_eq!(parsed.value, date("2026-03-20"));
        assert_eq!(parsed.fuel, 3);
        for invalid in ["2026-3-20", "2026-02-30", "2026-03-20T00:00:00Z", "２０２６-03-20", ""] {
            assert_eq!(call(Function::ParseDate, &[Value::text(invalid)]).value, Value::Nothing);
        }
    }

    #[test]
    fn ac_blt_48_clamps_and_checks_offsets_before_arithmetic() {
        use Function::{AddDays, AddMonths, AddYears};
        for (when, amount, op, expected) in [
            ("2026-01-31", "1", AddMonths, "2026-02-28"),
            ("2024-01-31", "1", AddMonths, "2024-02-29"),
            ("2026-03-31", "-1", AddMonths, "2026-02-28"),
            ("2024-02-29", "1", AddYears, "2025-02-28"),
            ("2024-02-28", "2", AddDays, "2024-03-01"),
        ] {
            assert_eq!(call(op, &[date(when), n(amount)]).value, date(expected));
        }
        let clamped = call(AddMonths, &[date("2026-01-31"), n("1")]).value;
        assert_eq!(call(AddMonths, &[clamped, n("-1")]).value, date("2026-01-28"));
        for (when, amount, op, expected) in [
            ("9999-12-31", "1", AddDays, "after 9999"),
            ("0001-01-01", "-1", AddDays, "before 0001"),
            ("2026-01-31", "100000000000000000000", AddDays, "after 9999"),
            ("2026-01-31", "-100000000000000000000", AddDays, "before 0001"),
            ("2026-01-31", "1000000000000000000000000000", AddYears, "after 9999"),
            ("2026-01-31", "1.5", AddDays, "whole number"),
            ("9999-12-31", "1", AddMonths, "after 9999"),
        ] {
            error(op, &[date(when), n(amount)], expected);
        }
    }

    #[test]
    fn ac_blt_49_between_counts_whole_units_in_both_directions() {
        use Function::{DaysBetween, MonthsBetween, YearsBetween};
        for (a, b, op, expected) in [
            ("2026-03-20", "2026-03-01", DaysBetween, "-19"),
            ("2026-01-31", "2026-02-28", MonthsBetween, "0"),
            ("2026-02-28", "2026-01-31", MonthsBetween, "0"),
            ("2026-03-31", "2026-02-28", MonthsBetween, "-1"),
            ("2000-02-29", "2001-02-28", MonthsBetween, "11"),
            ("2000-02-29", "2001-02-28", YearsBetween, "0"),
            ("2001-02-28", "2000-02-29", YearsBetween, "0"),
            ("2000-02-29", "2001-03-01", YearsBetween, "1"),
            ("2001-03-01", "2000-02-29", YearsBetween, "-1"),
        ] {
            assert_eq!(call(op, &[date(a), date(b)]).value, n(expected));
        }
        let a = date("2026-01-31");
        let b = call(Function::AddMonths, &[a.clone(), n("1")]).value;
        assert_eq!(call(MonthsBetween, &[a, b]).value, n("0"));
    }

    #[test]
    fn ac_blt_50_weekday_month_end_and_canonical_text() {
        for (when, expected) in [("1970-01-01", "3"), ("2026-12-07", "0"), ("0001-01-01", "0")] {
            assert_eq!(call(Function::Weekday, &[date(when)]).value, n(expected));
        }
        for (when, expected) in [("2024-02-10", "2024-02-29"), ("2100-02-01", "2100-02-28")] {
            assert_eq!(call(Function::EndOfMonth, &[date(when)]).value, date(expected));
        }
        let made = call(Function::Date, &[n("2026"), n("3"), n("20")]).value;
        let out = call(Function::ToText, &[made]);
        assert_eq!(out.value, Value::text("2026-03-20"));
        assert_eq!(out.fuel, 2);
        assert_eq!(Date::from_day_number(-719_163), None);
        assert_eq!(Date::from_day_number(2_932_897), None);
    }

    #[test]
    fn ac_blt_52_pattern_parse_format_and_metering() {
        for (input, pattern, expected) in [
            ("20/3/2026", "%d/%m/%Y", date("2026-03-20")),
            ("2026-03-20", "%d/%m/%Y", Value::Nothing),
            ("2026320", "%Y%m%d", Value::Nothing),
            ("20260320", "%Y%m%d", date("2026-03-20")),
            (" 2026%03/2 ", "%Y%%%m/%-d", date("2026-03-02")),
            ("2026/03%2", "%Y/%m%%%-d", date("2026-03-02")),
            ("2026/3%2", "%Y/%m%%%-d", Value::Nothing),
            ("2026/31/2", "%Y/%m1/%-d", date("2026-03-02")),
        ] {
            assert_eq!(
                call(Function::ParseDate, &[Value::text(input), Value::text(pattern)]).value,
                expected
            );
        }
        for (pattern, expected) in [("%-d.%-m.%Y", "20.3.2026"), ("%Y%m%d", "20260320"), ("100%%", "100%")] {
            let args = [date("2026-03-20"), Value::text(pattern)];
            let out = call(Function::FormatDate, &args);
            assert_eq!(out.value, Value::text(expected));
            assert_eq!(out.fuel, 3);
            assert_eq!(
                Function::FormatDate.call(&args, 2, 0).expect_err("fuel first"),
                Error::OutOfFuel
            );
        }
    }
}
