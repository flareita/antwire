//! Dates without time zone data: Unix time to a civil date in UTC and
//! back, after Howard Hinnant's algorithms. For the log and the rooms.

/// A moment as people read it, in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
    /// 1 Monday to 7 Sunday.
    pub weekday: i64,
}

/// The date of Unix time `t`, in UTC.
pub fn date(t: i64) -> Date {
    let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Date {
        year,
        month,
        day,
        hour: secs / 3600,
        minute: secs % 3600 / 60,
        second: secs % 60,
        // 1 January 1970 was a Thursday.
        weekday: (days.rem_euclid(7) + 3) % 7 + 1,
    }
}

/// How many days `month` has in `year`.
pub fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 31,
    }
}

/// Unix time of a date in UTC, or why it is not a date. Years go from 1 to
/// 9999.
pub fn time(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> Result<i64, String> {
    if !(1..=9999).contains(&year) {
        return Err(format!("year {year} is not from 1 to 9999"));
    }
    if !(1..=12).contains(&month) {
        return Err(format!("month {month} is not from 1 to 12"));
    }
    if !(1..=days_in_month(year, month)).contains(&day) {
        return Err(format!("{year}-{month:02} has no day {day}"));
    }
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) {
        return Err(format!("{hour}:{minute:02}:{second:02} is not a time of day"));
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Ok(days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_of_known_moments() {
        let d = date(0);
        assert_eq!((d.year, d.month, d.day, d.hour, d.weekday), (1970, 1, 1, 0, 4));
        let d = date(951_782_400);
        assert_eq!((d.year, d.month, d.day, d.weekday), (2000, 2, 29, 2));
        let d = date(1_797_675_123);
        assert_eq!((d.year, d.month, d.day, d.hour, d.minute, d.second), (2026, 12, 19, 10, 12, 3));
        assert_eq!(d.weekday, 6);
        let d = date(-1);
        assert_eq!((d.year, d.month, d.day, d.hour, d.minute, d.second), (1969, 12, 31, 23, 59, 59));
    }

    #[test]
    fn time_and_date_agree() {
        for t in (-2_000_000_000i64..4_000_000_000).step_by(86_399 * 37) {
            let d = date(t);
            assert_eq!(time(d.year, d.month, d.day, d.hour, d.minute, d.second), Ok(t), "{d:?}");
        }
        assert_eq!(time(1, 1, 1, 0, 0, 0).map(|t| date(t).year), Ok(1));
        assert_eq!(time(9999, 12, 31, 23, 59, 59).map(|t| date(t).day), Ok(31));
        // Far times never panic.
        let _ = date(i64::MIN);
        let _ = date(i64::MAX);
    }

    #[test]
    fn days_that_do_not_exist_are_refused() {
        assert!(time(2026, 2, 29, 0, 0, 0).is_err());
        assert!(time(2028, 2, 29, 0, 0, 0).is_ok());
        assert!(time(1900, 2, 29, 0, 0, 0).is_err());
        assert!(time(2000, 2, 29, 0, 0, 0).is_ok());
        assert!(time(2026, 13, 1, 0, 0, 0).is_err());
        assert!(time(2026, 4, 31, 0, 0, 0).is_err());
        assert!(time(2026, 1, 1, 24, 0, 0).is_err());
        assert!(time(0, 1, 1, 0, 0, 0).is_err());
    }
}
