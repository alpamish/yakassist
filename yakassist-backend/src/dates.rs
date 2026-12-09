//! Date-range resolution for business queries.
//!
//! All "today"/"yesterday"/month boundaries are computed in Afghanistan local
//! time (`Asia/Kabul`, UTC+04:30, no DST). Database filters are expressed as a
//! start-inclusive / end-exclusive pair of `DATE` values, which avoids
//! double-counting records on a boundary.

use chrono::{Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Utc};

/// Afghanistan has used UTC+04:30 without daylight saving since 1945.
pub const KABUL_OFFSET_SECONDS: i32 = 4 * 3600 + 30 * 60;

pub fn kabul_offset() -> FixedOffset {
    FixedOffset::east_opt(KABUL_OFFSET_SECONDS).expect("valid Kabul offset")
}

/// Current instant in Kabul.
pub fn kabul_now() -> chrono::DateTime<FixedOffset> {
    Utc::now().with_timezone(&kabul_offset())
}

/// Today's date in Kabul. Never use `Utc::now().date_naive()` for business days.
pub fn today_in_kabul() -> NaiveDate {
    kabul_now().date_naive()
}

/// Today's date in Kabul for a supplied UTC instant (testable).
pub fn today_in_kabul_at(now_utc: chrono::DateTime<Utc>) -> NaiveDate {
    now_utc.with_timezone(&kabul_offset()).date_naive()
}

/// Noon in Kabul on `date`, expressed as a UTC instant.
///
/// Business movements are stamped at noon so that a date-only request can
/// never drift into the previous or next UTC day when read back.
pub fn kabul_noon_utc(date: NaiveDate) -> Option<chrono::DateTime<Utc>> {
    kabul_offset()
        .from_local_datetime(&date.and_hms_opt(12, 0, 0)?)
        .single()
        .map(|dt| dt.with_timezone(&Utc))
}

/// A half-open date interval: `from` inclusive, `to` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateRange {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}

impl DateRange {
    pub const ALL: Self = Self {
        from: None,
        to: None,
    };

    pub fn day(date: NaiveDate) -> Self {
        Self {
            from: Some(date),
            to: Some(date + Duration::days(1)),
        }
    }

    pub fn between(from: NaiveDate, to: NaiveDate) -> Self {
        Self {
            from: Some(from),
            to: Some(to),
        }
    }

    pub fn is_all(&self) -> bool {
        self.from.is_none() && self.to.is_none()
    }
}

/// Date expressions the assistant understands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DateRangeSpec {
    Today,
    Yesterday,
    ThisWeek,
    LastWeek,
    ThisMonth,
    LastMonth,
    ThisYear,
    LastYear,
    /// Gregorian month. `year = None` means the most recent occurrence.
    Month {
        year: Option<i32>,
        month: u32,
    },
    Year(i32),
    /// Gregorian absolute range, `to` inclusive as supplied by the user/AI.
    Absolute {
        from: NaiveDate,
        to: NaiveDate,
    },
    /// Afghan Shamsi month, `year = None` means the most recent occurrence.
    ShamsiMonth {
        year: Option<i32>,
        month: u32,
    },
    All,
}

impl DateRangeSpec {
    /// Resolve relative to a Kabul "today".
    pub fn resolve(&self, today: NaiveDate) -> DateRange {
        match self {
            DateRangeSpec::Today => DateRange::day(today),
            DateRangeSpec::Yesterday => DateRange::day(today - Duration::days(1)),
            DateRangeSpec::ThisWeek => {
                let start = week_start(today);
                DateRange::between(start, start + Duration::days(7))
            }
            DateRangeSpec::LastWeek => {
                let start = week_start(today) - Duration::days(7);
                DateRange::between(start, start + Duration::days(7))
            }
            DateRangeSpec::ThisMonth => {
                let start =
                    NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
                DateRange::between(start, next_month_start(start))
            }
            DateRangeSpec::LastMonth => {
                let this_start =
                    NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
                let start = prev_month_start(this_start);
                DateRange::between(start, this_start)
            }
            DateRangeSpec::ThisYear => {
                let start = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);
                let end = NaiveDate::from_ymd_opt(today.year() + 1, 1, 1).unwrap_or(today);
                DateRange::between(start, end)
            }
            DateRangeSpec::LastYear => {
                let start = NaiveDate::from_ymd_opt(today.year() - 1, 1, 1).unwrap_or(today);
                let end = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);
                DateRange::between(start, end)
            }
            DateRangeSpec::Month { year, month } => {
                let year = year.unwrap_or_else(|| {
                    // If the requested month has not started yet, use last year.
                    if *month > today.month() {
                        today.year() - 1
                    } else {
                        today.year()
                    }
                });
                month_range(year, *month).unwrap_or(DateRange::ALL)
            }
            DateRangeSpec::Year(year) => {
                let start = NaiveDate::from_ymd_opt(*year, 1, 1).unwrap_or(today);
                let end = NaiveDate::from_ymd_opt(*year + 1, 1, 1).unwrap_or(today);
                DateRange::between(start, end)
            }
            DateRangeSpec::Absolute { from, to } => {
                // The spec is inclusive at both ends; the query is end-exclusive.
                let exclusive = *to + Duration::days(1);
                if exclusive > *from {
                    DateRange::between(*from, exclusive)
                } else {
                    DateRange::day(*from)
                }
            }
            DateRangeSpec::ShamsiMonth { year, month } => shamsi_month_range(today, *year, *month),
            DateRangeSpec::All => DateRange::ALL,
        }
    }
}

/// Afghanistan's week starts on Saturday.
fn week_start(date: NaiveDate) -> NaiveDate {
    // chrono only exposes Sunday/Monday-based helpers; Saturday is index 6 in
    // the Sunday-based week.
    let days_since_saturday = ((date.weekday().num_days_from_sunday() + 1) % 7) as i64;
    date - Duration::days(days_since_saturday)
}

fn next_month_start(first_of_month: NaiveDate) -> NaiveDate {
    if first_of_month.month() == 12 {
        NaiveDate::from_ymd_opt(first_of_month.year() + 1, 1, 1).unwrap_or(first_of_month)
    } else {
        NaiveDate::from_ymd_opt(first_of_month.year(), first_of_month.month() + 1, 1)
            .unwrap_or(first_of_month)
    }
}

fn prev_month_start(first_of_month: NaiveDate) -> NaiveDate {
    if first_of_month.month() == 1 {
        NaiveDate::from_ymd_opt(first_of_month.year() - 1, 12, 1).unwrap_or(first_of_month)
    } else {
        NaiveDate::from_ymd_opt(first_of_month.year(), first_of_month.month() - 1, 1)
            .unwrap_or(first_of_month)
    }
}

fn month_range(year: i32, month: u32) -> Option<DateRange> {
    let start = NaiveDate::from_ymd_opt(year, month, 1)?;
    Some(DateRange::between(start, next_month_start(start)))
}

/// Gregorian month number from an English month name (or 3-letter abbreviation).
pub fn gregorian_month_from_name(name: &str) -> Option<u32> {
    let n = name.trim().to_ascii_lowercase();
    let months = [
        ("january", 1),
        ("february", 2),
        ("march", 3),
        ("april", 4),
        ("may", 5),
        ("june", 6),
        ("july", 7),
        ("august", 8),
        ("september", 9),
        ("october", 10),
        ("november", 11),
        ("december", 12),
    ];
    for (full, number) in months {
        if n == full || (n.len() >= 3 && full.starts_with(&n)) {
            return Some(number);
        }
    }
    None
}

/// Afghan Shamsi month number from a Dari month name.
pub fn shamsi_month_from_name(name: &str) -> Option<u32> {
    let n = normalize_fa(name);
    let months = [
        ("حمل", 1),
        ("ثور", 2),
        ("جوزا", 3),
        ("سرطان", 4),
        ("اسد", 5),
        ("سنبله", 6),
        ("میزان", 7),
        ("عقرب", 8),
        ("قوس", 9),
        ("جدی", 10),
        ("دلو", 11),
        ("حوت", 12),
    ];
    months
        .iter()
        .find(|(name, _)| n.contains(name))
        .map(|(_, number)| *number)
}

/// Normalize Persian-Arabic text for keyword matching.
pub fn normalize_fa(input: &str) -> String {
    input
        .chars()
        .filter_map(|c| match c {
            '\u{064A}' => Some('ی'), // Arabic yeh -> Persian yeh
            '\u{0643}' => Some('ک'), // Arabic kaf -> Persian kaf
            '\u{0629}' => Some('ه'), // teh marbuta -> heh
            '\u{0640}' => None,      // tatweel
            '\u{200C}' => Some(' '), // ZWNJ -> space
            '\u{200D}' => None,      // ZWJ
            c if ('\u{064B}'..='\u{065F}').contains(&c) => None, // harakat
            '\u{0670}' => None,
            c => Some(c),
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Convert an Afghan Shamsi (Jalali) date to Gregorian.
pub fn shamsi_to_gregorian(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let jy = year + 1595;
    let mut days = -355668
        + 365 * jy
        + (jy / 33) * 8
        + ((jy % 33) + 3) / 4
        + day as i32
        + if month < 7 {
            (month as i32 - 1) * 31
        } else {
            (month as i32 - 7) * 30 + 186
        };

    let mut gy = 400 * (days / 146097);
    days %= 146097;
    if days > 36524 {
        days -= 1;
        gy += 100 * (days / 36524);
        days %= 36524;
        if days >= 365 {
            days += 1;
        }
    }
    gy += 4 * (days / 1461);
    days %= 1461;
    if days > 365 {
        gy += (days - 1) / 365;
        days = (days - 1) % 365;
    }
    let mut gd = days + 1;

    let leap = (gy % 4 == 0 && gy % 100 != 0) || gy % 400 == 0;
    let month_lengths = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut gm = 1u32;
    for (index, length) in month_lengths.iter().enumerate() {
        if gd <= *length {
            gm = index as u32 + 1;
            break;
        }
        gd -= *length;
    }
    NaiveDate::from_ymd_opt(gy, gm, gd as u32)
}

/// Convert Gregorian to Shamsi (used for labels and month resolution).
pub fn gregorian_to_shamsi(date: NaiveDate) -> (i32, u32, u32) {
    let gy = date.year();
    let gm = date.month();
    let gd = date.day();
    let g_d_m = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let gy2 = if gm > 2 { gy + 1 } else { gy };
    let mut days = 355666 + (365 * gy) + ((gy2 + 3) / 4) - ((gy2 + 99) / 100)
        + ((gy2 + 399) / 400)
        + gd as i32
        + g_d_m[(gm - 1) as usize];
    let mut jy = -1595 + (33 * (days / 12053));
    days %= 12053;
    jy += 4 * (days / 1461);
    days %= 1461;
    if days > 365 {
        jy += (days - 1) / 365;
        days = (days - 1) % 365;
    }
    let (jm, jd) = if days < 186 {
        (1 + days / 31, 1 + days % 31)
    } else {
        (7 + (days - 186) / 30, 1 + (days - 186) % 30)
    };
    (jy, jm as u32, jd as u32)
}

/// Resolve an Afghan Shamsi month to its Gregorian half-open range.
/// If `year` is None, use the most recent occurrence of that month.
pub fn shamsi_month_range(today: NaiveDate, year: Option<i32>, month: u32) -> DateRange {
    let (current_jy, _, _) = gregorian_to_shamsi(today);
    let mut jy = year.unwrap_or(current_jy);
    let start = shamsi_to_gregorian(jy, month, 1);
    if year.is_none() {
        if let Some(start_date) = start {
            if start_date > today {
                jy -= 1;
            }
        }
    }
    let Some(start) = shamsi_to_gregorian(jy, month, 1) else {
        return DateRange::ALL;
    };
    let next = if month == 12 {
        shamsi_to_gregorian(jy + 1, 1, 1)
    } else {
        shamsi_to_gregorian(jy, month + 1, 1)
    };
    match next {
        Some(end) => DateRange::between(start, end),
        None => DateRange::ALL,
    }
}

/// A human label for a resolved range, localized.
pub fn range_label(
    spec: &DateRangeSpec,
    today: NaiveDate,
    lang: yakassist_core::Language,
) -> String {
    use yakassist_core::Language;
    let en = matches!(lang, Language::English);
    match spec {
        DateRangeSpec::Today => {
            if en {
                "Today".into()
            } else {
                "امروز".into()
            }
        }
        DateRangeSpec::Yesterday => {
            if en {
                "Yesterday".into()
            } else {
                "دیروز".into()
            }
        }
        DateRangeSpec::ThisWeek => {
            if en {
                "This week".into()
            } else {
                "این هفته".into()
            }
        }
        DateRangeSpec::LastWeek => {
            if en {
                "Last week".into()
            } else {
                "هفته گذشته".into()
            }
        }
        DateRangeSpec::ThisMonth => {
            if en {
                "This month".into()
            } else {
                "این ماه".into()
            }
        }
        DateRangeSpec::LastMonth => {
            if en {
                "Last month".into()
            } else {
                "ماه گذشته".into()
            }
        }
        DateRangeSpec::ThisYear => {
            if en {
                "This year".into()
            } else {
                "امسال".into()
            }
        }
        DateRangeSpec::LastYear => {
            if en {
                "Last year".into()
            } else {
                "سال گذشته".into()
            }
        }
        DateRangeSpec::Month { month, .. } => {
            let year = DateRangeSpec::Month {
                year: None,
                month: *month,
            }
            .resolve(today)
            .from
            .map(|d| d.year())
            .unwrap_or(today.year());
            let name = gregorian_month_name(*month);
            if en {
                format!("{name} {year}")
            } else {
                format!("{name} {year}")
            }
        }
        DateRangeSpec::Year(year) => format!("{year}"),
        DateRangeSpec::ShamsiMonth { month, .. } => {
            let name = shamsi_month_name(*month);
            let (jy, _, _) = gregorian_to_shamsi(today);
            if en {
                format!("{name} {jy}")
            } else {
                format!("{name} {jy}")
            }
        }
        DateRangeSpec::Absolute { from, to } => {
            if from == to {
                format!("{from}")
            } else {
                format!("{from} – {to}")
            }
        }
        DateRangeSpec::All => {
            if en {
                "All time".into()
            } else {
                "همه وقت".into()
            }
        }
    }
}

fn gregorian_month_name(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

fn shamsi_month_name(month: u32) -> &'static str {
    match month {
        1 => "حمل",
        2 => "ثور",
        3 => "جوزا",
        4 => "سرطان",
        5 => "اسد",
        6 => "سنبله",
        7 => "میزان",
        8 => "عقرب",
        9 => "قوس",
        10 => "جدی",
        11 => "دلو",
        12 => "حوت",
        _ => "",
    }
}

/// Build a Kabul timestamp for tests / diagnostics.
pub fn kabul_datetime(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
) -> Option<chrono::DateTime<FixedOffset>> {
    kabul_offset()
        .with_ymd_and_hms(year, month, day, hour, minute, 0)
        .single()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn kabul_midnight_boundary() {
        // 2026-11-24 20:00 UTC == 2026-11-25 00:30 Kabul.
        let utc = Utc.with_ymd_and_hms(2026, 11, 24, 20, 0, 0).unwrap();
        assert_eq!(today_in_kabul_at(utc), d(2026, 11, 25));
        // 2026-11-24 19:29 UTC == 2026-11-24 23:59 Kabul.
        let utc = Utc.with_ymd_and_hms(2026, 11, 24, 19, 29, 0).unwrap();
        assert_eq!(today_in_kabul_at(utc), d(2026, 11, 24));
    }

    #[test]
    fn today_and_yesterday_are_half_open() {
        let today = d(2026, 11, 25);
        let r = DateRangeSpec::Today.resolve(today);
        assert_eq!(r.from, Some(d(2026, 11, 25)));
        assert_eq!(r.to, Some(d(2026, 11, 26)));

        let r = DateRangeSpec::Yesterday.resolve(today);
        assert_eq!(r.from, Some(d(2026, 11, 24)));
        assert_eq!(r.to, Some(d(2026, 11, 25)));
    }

    #[test]
    fn month_ranges_cross_year() {
        let today = d(2026, 1, 10);
        let r = DateRangeSpec::LastMonth.resolve(today);
        assert_eq!(r.from, Some(d(2025, 12, 1)));
        assert_eq!(r.to, Some(d(2026, 1, 1)));

        let r = DateRangeSpec::ThisMonth.resolve(today);
        assert_eq!(r.from, Some(d(2026, 1, 1)));
        assert_eq!(r.to, Some(d(2026, 2, 1)));
    }

    #[test]
    fn year_transition() {
        let today = d(2026, 12, 31);
        let r = DateRangeSpec::ThisYear.resolve(today);
        assert_eq!(r.from, Some(d(2026, 1, 1)));
        assert_eq!(r.to, Some(d(2027, 1, 1)));
        let r = DateRangeSpec::LastYear.resolve(today);
        assert_eq!(r.from, Some(d(2025, 1, 1)));
        assert_eq!(r.to, Some(d(2026, 1, 1)));
    }

    #[test]
    fn weeks_start_on_saturday() {
        // 2026-11-25 is a Wednesday. Saturday is 2026-11-21.
        let today = d(2026, 11, 25);
        let r = DateRangeSpec::ThisWeek.resolve(today);
        assert_eq!(r.from, Some(d(2026, 11, 21)));
        assert_eq!(r.to, Some(d(2026, 11, 28)));
    }

    #[test]
    fn shamsi_month_names() {
        assert_eq!(shamsi_month_from_name("عقرب"), Some(8));
        assert_eq!(shamsi_month_from_name("قوس"), Some(9));
        assert_eq!(shamsi_month_from_name("حوت"), Some(12));
        assert_eq!(shamsi_month_from_name("میزان"), Some(7));
    }

    #[test]
    fn shamsi_conversion_known_dates() {
        // 1405-08-01 == 2026-10-23; 1405-09-01 == 2026-11-22.
        assert_eq!(shamsi_to_gregorian(1405, 8, 1), Some(d(2026, 10, 23)));
        assert_eq!(shamsi_to_gregorian(1405, 9, 1), Some(d(2026, 11, 22)));
        let (jy, jm, jd) = gregorian_to_shamsi(d(2026, 11, 25));
        assert_eq!((jy, jm, jd), (1405, 9, 4));
    }

    #[test]
    fn shamsi_month_resolves_to_recent_occurrence() {
        let today = d(2026, 11, 25);
        let r = DateRangeSpec::ShamsiMonth {
            year: None,
            month: 8,
        }
        .resolve(today);
        assert_eq!(r.from, Some(d(2026, 10, 23)));
        assert_eq!(r.to, Some(d(2026, 11, 22)));
    }

    #[test]
    fn absolute_range_is_inclusive_end() {
        let today = d(2026, 11, 25);
        let r = DateRangeSpec::Absolute {
            from: d(2026, 11, 1),
            to: d(2026, 11, 3),
        }
        .resolve(today);
        assert_eq!(r.from, Some(d(2026, 11, 1)));
        assert_eq!(r.to, Some(d(2026, 11, 4)));
    }

    #[test]
    fn gregorian_month_name() {
        assert_eq!(gregorian_month_from_name("November"), Some(11));
        assert_eq!(gregorian_month_from_name("nov"), Some(11));
        assert_eq!(gregorian_month_from_name("nope"), None);
    }
}
