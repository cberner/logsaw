/// Formats seconds since the Unix epoch, and optionally milliseconds, as an RFC 3339 time in UTC.
pub fn format_time(seconds: u64, millis: Option<u32>) -> String {
    let days = seconds / 86_400;
    let time = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let fraction = millis.map_or(String::new(), |millis| format!(".{millis:03}"));
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{fraction}Z",
        time / 3600,
        time % 3600 / 60,
        time % 60
    )
}

/// Converts days since 1970-01-01 to a proleptic Gregorian date, with the algorithm from Howard
/// Hinnant's "chrono-Compatible Low-Level Date Algorithms".
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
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
    fn formats_dates() {
        assert_eq!(format_time(0, None), "1970-01-01T00:00:00Z");
        assert_eq!(format_time(951_782_400, None), "2000-02-29T00:00:00Z");
        assert_eq!(format_time(1_798_761_599, None), "2026-12-31T23:59:59Z");
        assert_eq!(format_time(4_107_542_400, None), "2100-03-01T00:00:00Z");
        assert_eq!(
            format_time(1_796_519_821, Some(7)),
            "2026-12-06T01:17:01.007Z"
        );
    }
}
