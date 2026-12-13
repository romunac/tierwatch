//! RFC 3339 timestamps without a date-time dependency.

/// Seconds in one day.
const SECONDS_PER_DAY: u64 = 86_400;

/// Formats seconds since the Unix epoch as an RFC 3339 UTC timestamp, such
/// as `2026-12-11T15:51:47Z`.
#[must_use]
pub fn rfc3339_utc(unix_seconds: u64) -> String {
    let seconds_of_day = unix_seconds % SECONDS_PER_DAY;
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        utc_date(unix_seconds),
        seconds_of_day / 3_600,
        seconds_of_day % 3_600 / 60,
        seconds_of_day % 60
    )
}

/// Formats the UTC calendar date of seconds since the Unix epoch, such as
/// `2026-12-11`.
#[must_use]
pub fn utc_date(unix_seconds: u64) -> String {
    let (year, month, day) = civil_from_days(unix_seconds / SECONDS_PER_DAY);
    format!("{year:04}-{month:02}-{day:02}")
}

/// True for a real calendar date written as `YYYY-MM-DD`, such as
/// `2026-12-11`; false for `2026-02-30` or `2026-1-5`.
#[must_use]
pub fn is_iso_date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    let number = |part: &str, len: usize| {
        (part.len() == len && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u64>().ok())
            .flatten()
    };
    let (Some(year), Some(month), Some(day)) = (number(year, 4), number(month, 2), number(day, 2))
    else {
        return false;
    };
    (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)
}

/// Days since 1970-01-01 of a date written as `YYYY-MM-DD`, or `None` if
/// [`is_iso_date`] rejects it or it is before 1970.
#[must_use]
pub fn days_from_iso_date(text: &str) -> Option<u64> {
    if !is_iso_date(text) {
        return None;
    }
    let mut parts = text.split('-').map(|part| part.parse::<u64>().ok());
    let (Some(Some(year)), Some(Some(month)), Some(Some(day))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if year < 1970 {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

/// Formats days since 1970-01-01 as `YYYY-MM-DD`.
#[must_use]
pub fn iso_date_from_days(days: u64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The inverse of [`civil_from_days`], Howard Hinnant's `days_from_civil`,
/// for dates on or after the epoch.
fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
    // Count years from March, so a leap day is the last day of its year.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year / 400;
    let year_of_era = year % 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn days_in_month(year: u64, month: u64) -> u64 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Converts days since 1970-01-01 into a proleptic Gregorian date.
///
/// This is Howard Hinnant's `civil_from_days`, restricted to dates on or
/// after the epoch: <https://howardhinnant.github.io/date_algorithms.html>.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    // Shift the epoch to 0000-03-01 so leap days fall at the end of a year.
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_instants_format_correctly() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        // `date -u -d @1797004307`
        assert_eq!(rfc3339_utc(1_797_004_307), "2026-12-11T15:51:47Z");
        // A leap day and the second before midnight.
        assert_eq!(rfc3339_utc(951_868_799), "2000-02-29T23:59:59Z");
        assert_eq!(rfc3339_utc(951_868_800), "2000-03-01T00:00:00Z");
        assert_eq!(rfc3339_utc(1_735_689_599), "2024-12-31T23:59:59Z");
    }

    #[test]
    fn dates_are_the_first_part_of_the_timestamp() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(1_797_004_307), "2026-12-11");
        assert_eq!(utc_date(951_868_799), "2000-02-29");
    }

    #[test]
    fn iso_dates_must_be_real_days() {
        for good in ["2026-12-11", "2000-02-29", "2024-02-29", "1999-12-31"] {
            assert!(is_iso_date(good), "{good}");
        }
        for bad in [
            "",
            "2026-12",
            "2026-1-05",
            "26-12-11",
            "2026-13-01",
            "2026-00-10",
            "2026-04-31",
            "1900-02-29",
            "2026-02-29",
            "2026-12-11T00:00:00Z",
            "+026-12-11",
        ] {
            assert!(!is_iso_date(bad), "{bad}");
        }
    }

    #[test]
    fn iso_dates_convert_to_days_and_back() {
        assert_eq!(days_from_iso_date("1970-01-01"), Some(0));
        assert_eq!(days_from_iso_date("2026-11-12"), Some(20_769));
        assert_eq!(days_from_iso_date("2000-02-29"), Some(11_016));
        assert_eq!(days_from_iso_date("2026-02-30"), None);
        assert_eq!(days_from_iso_date("1969-12-31"), None);
        for days in (0..48_000).step_by(97) {
            assert_eq!(days_from_iso_date(&iso_date_from_days(days)), Some(days));
        }
    }

    #[test]
    fn every_day_follows_the_previous_one() {
        // Walks 1970 to about 2100 and checks the calendar never skips or
        // repeats a day.
        let mut previous = civil_from_days(0);
        for days in 1..48_000 {
            let current = civil_from_days(days);
            let next_day = (previous.0, previous.1, previous.2 + 1);
            let next_month = (previous.0, previous.1 + 1, 1);
            let next_year = (previous.0 + 1, 1, 1);
            assert!(
                current == next_day || current == next_month || current == next_year,
                "{previous:?} -> {current:?}"
            );
            previous = current;
        }
        assert_eq!(previous.0, 2101);
    }
}
