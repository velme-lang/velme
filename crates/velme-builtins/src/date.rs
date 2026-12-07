//! Calendar day values and the shared source and JSON format (R-TYP-35–37).

use std::fmt;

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
        let digits = |bytes: &[u8]| {
            bytes.iter().try_fold(0, |number, digit| {
                digit.is_ascii_digit().then(|| 10 * number + i32::from(digit - b'0'))
            })
        };
        let year = digits(&[y1, y2, y3, y4]).ok_or(DateError::Format)?;
        let month = digits(&[m1, m2]).ok_or(DateError::Format)?;
        let day = digits(&[d1, d2]).ok_or(DateError::Format)?;
        if year == 0 {
            return Err(DateError::Year);
        }
        let index = usize::try_from(month - 1).map_err(|_| DateError::Month)?;
        let &(name, days) = MONTHS.get(index).ok_or(DateError::Month)?;
        let leap = month == 2 && year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = days + i32::from(leap);
        if !(1..=days).contains(&day) {
            return Err(DateError::Day {
                year,
                month: name,
                days,
            });
        }
        Ok(Self(days_from_civil(year, month, day)))
    }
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
        let days = self.0 + 719_468;
        let era = days.div_euclid(146_097);
        let day_of_era = days.rem_euclid(146_097);
        let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let march_month = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * march_month + 2) / 5 + 1;
        let month = (march_month + 2) % 12 + 1;
        let year = year_of_era + era * 400 + i32::from(month <= 2);
        write!(f, "{year:04}-{month:02}-{day:02}")
    }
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
