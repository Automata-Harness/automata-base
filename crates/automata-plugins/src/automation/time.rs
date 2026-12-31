// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deterministic civil time, timezone and cron helpers for automations.

use std::collections::BTreeSet;

const MINUTES_PER_DAY: i64 = 1_440;
const MAX_CRON_SEARCH_MINUTES: i64 = 366 * 24 * 60;

/// Supported timezone identifiers with fixed civil/DST rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Utc,
    EuropeBerlin,
    EuropeParis,
    AmericaNewYork,
    AsiaTokyo,
}

#[derive(Debug, Clone, Copy)]
enum DstRule {
    None,
    Eu,
    Us,
}

impl Zone {
    /// Parse a supported timezone identifier.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "UTC" | "Etc/UTC" => Some(Self::Utc),
            "Europe/Berlin" => Some(Self::EuropeBerlin),
            "Europe/Paris" => Some(Self::EuropeParis),
            "America/New_York" => Some(Self::AmericaNewYork),
            "Asia/Tokyo" => Some(Self::AsiaTokyo),
            _ => None,
        }
    }

    /// Canonical identifier.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Utc => "UTC",
            Self::EuropeBerlin => "Europe/Berlin",
            Self::EuropeParis => "Europe/Paris",
            Self::AmericaNewYork => "America/New_York",
            Self::AsiaTokyo => "Asia/Tokyo",
        }
    }

    /// Closed list of supported timezone identifiers.
    #[must_use]
    pub fn supported() -> Vec<&'static str> {
        vec![
            "UTC",
            "Etc/UTC",
            "Europe/Berlin",
            "Europe/Paris",
            "America/New_York",
            "Asia/Tokyo",
        ]
    }

    const fn rule(self) -> (i32, i32, DstRule) {
        match self {
            Self::Utc => (0, 0, DstRule::None),
            Self::EuropeBerlin | Self::EuropeParis => (60, 120, DstRule::Eu),
            Self::AmericaNewYork => (-300, -240, DstRule::Us),
            Self::AsiaTokyo => (540, 540, DstRule::None),
        }
    }
}

fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = i64::from(month);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = u64::try_from(z - era * 146_097).unwrap_or(0);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::try_from(yoe).unwrap_or(0) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (
        i32::try_from(year).unwrap_or(0),
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

fn weekday_from_days(days: i64) -> u32 {
    u32::try_from((days + 4).rem_euclid(7)).unwrap_or(0)
}

const fn month_length(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

#[derive(Clone, Copy)]
enum WeekdayOccurrence {
    Last,
    Nth(u32),
}

fn nth_weekday(year: i32, month: u32, weekday: u32, occurrence: WeekdayOccurrence) -> Option<u32> {
    let length = month_length(year, month);
    let first_day = days_from_civil(year, month, 1);
    let first_weekday = weekday_from_days(first_day);
    let offset = (weekday + 7 - first_weekday) % 7;
    let mut day = 1 + offset;
    match occurrence {
        WeekdayOccurrence::Last => {
            while day + 7 <= length {
                day += 7;
            }
            (day <= length).then_some(day)
        }
        WeekdayOccurrence::Nth(nth) => {
            let target = 1 + nth.saturating_sub(1) * 7 + offset;
            (target <= length).then_some(target)
        }
    }
}

fn transition_minutes(year: i32, zone: Zone) -> (Option<i64>, Option<i64>) {
    let (std_min, dst_min, rule) = zone.rule();
    let std_i = i64::from(std_min);
    let dst_i = i64::from(dst_min);
    let local_min = |month: u32, day: u32, hour: u32, minute: u32| -> i64 {
        days_from_civil(year, month, day) * MINUTES_PER_DAY
            + i64::from(hour) * 60
            + i64::from(minute)
    };
    match rule {
        DstRule::None => (None, None),
        DstRule::Eu => {
            let start_day = nth_weekday(year, 3, 0, WeekdayOccurrence::Last).unwrap_or(31);
            let end_day = nth_weekday(year, 10, 0, WeekdayOccurrence::Last).unwrap_or(31);
            (
                Some(local_min(3, start_day, 2, 0) - std_i),
                Some(local_min(10, end_day, 3, 0) - dst_i),
            )
        }
        DstRule::Us => {
            let start_day = nth_weekday(year, 3, 0, WeekdayOccurrence::Nth(2)).unwrap_or(8);
            let end_day = nth_weekday(year, 11, 0, WeekdayOccurrence::Nth(1)).unwrap_or(1);
            (
                Some(local_min(3, start_day, 2, 0) - std_i),
                Some(local_min(11, end_day, 2, 0) - dst_i),
            )
        }
    }
}

/// Construct a UTC Unix millisecond timestamp from civil UTC parts.
#[must_use]
pub fn utc_ms(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> u64 {
    let days = days_from_civil(year, month, day);
    let minutes = days * MINUTES_PER_DAY + i64::from(hour) * 60 + i64::from(minute);
    u64::try_from(minutes.saturating_mul(60_000)).unwrap_or(0)
}

/// Offset in minutes east of UTC for one UTC minute timestamp.
#[must_use]
pub fn offset_minutes(utc_min: i64, zone: Zone) -> i32 {
    let (std_min, dst_min, _) = zone.rule();
    if std_min == dst_min {
        return std_min;
    }
    let (year, _, _) = civil_from_days(utc_min.div_euclid(MINUTES_PER_DAY));
    let (start, end) = transition_minutes(year, zone);
    match (start, end) {
        (Some(start), Some(end)) if utc_min >= start && utc_min < end => dst_min,
        _ => std_min,
    }
}

/// Local minute value at a UTC minute timestamp.
#[must_use]
pub fn local_minute(utc_min: i64, zone: Zone) -> i64 {
    utc_min + i64::from(offset_minutes(utc_min, zone))
}

/// Local civil parts: year, month, day, hour, minute, weekday (Sunday=0).
#[must_use]
pub fn local_parts(utc_min: i64, zone: Zone) -> (i32, u32, u32, u32, u32, u32) {
    let local = local_minute(utc_min, zone);
    let days = local.div_euclid(MINUTES_PER_DAY);
    let minutes = local.rem_euclid(MINUTES_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    (
        year,
        month,
        day,
        u32::try_from(minutes / 60).unwrap_or(0),
        u32::try_from(minutes % 60).unwrap_or(0),
        weekday_from_days(days),
    )
}

/// Stable local wall-clock key used to deduplicate DST fall-back repeats.
#[must_use]
pub fn local_wall_key(utc_min: i64, zone: Zone) -> String {
    let (year, month, day, hour, minute, _) = local_parts(utc_min, zone);
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}@{}",
        zone.name()
    )
}

/// Parsed five-field cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSpec {
    minutes: Vec<bool>,
    hours: Vec<bool>,
    dom: Vec<bool>,
    months: Vec<bool>,
    dow: Vec<bool>,
    dom_restricted: bool,
    dow_restricted: bool,
}

#[derive(Clone, Copy)]
enum SundayWrap {
    Allowed,
    Forbidden,
}

fn parse_field(
    field: &str,
    min: u32,
    max: u32,
    sunday_wrap: SundayWrap,
) -> Result<(Vec<bool>, bool), String> {
    let size = usize::try_from(max + 1).unwrap_or(0);
    let mut values = vec![false; size];
    let restricted = field != "*";
    for part in field.split(',') {
        if part.is_empty() {
            return Err(String::from("empty cron field segment"));
        }
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step
                    .parse()
                    .map_err(|_| format!("invalid cron step `{step}`"))?;
                if step == 0 || step > max + 1 {
                    return Err(format!("invalid cron step `{step}`"));
                }
                (range, step)
            }
            None => (part, 1),
        };
        let (start, end) = if range == "*" {
            (min, max)
        } else if let Some((left, right)) = range.split_once('-') {
            let start: u32 = left
                .parse()
                .map_err(|_| format!("invalid cron value `{left}`"))?;
            let end: u32 = right
                .parse()
                .map_err(|_| format!("invalid cron value `{right}`"))?;
            if start < min || end > max || start > end {
                return Err(format!("cron range `{range}` out of bounds"));
            }
            (start, end)
        } else {
            let value: u32 = range
                .parse()
                .map_err(|_| format!("invalid cron value `{range}`"))?;
            if value < min || value > max {
                return Err(format!("cron value `{range}` out of bounds"));
            }
            (value, value)
        };
        let mut value = start;
        while value <= end {
            let normalized = if matches!(sunday_wrap, SundayWrap::Allowed) && value == 7 {
                0
            } else {
                value
            };
            if let Some(slot) = values.get_mut(normalized as usize) {
                *slot = true;
            }
            value += step;
        }
    }
    Ok((values, restricted))
}

impl CronSpec {
    /// Parse and validate a five-field cron expression.
    ///
    /// # Errors
    ///
    /// Refuses wrong field counts, empty segments, bad ranges, zero steps and
    /// out-of-bounds values.
    pub fn parse(expression: &str) -> Result<Self, String> {
        if expression.len() > 128 || expression.contains(['\0', '\n', '\r']) {
            return Err(String::from("cron expression is empty or too long"));
        }
        let fields: Vec<&str> = expression.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "cron expression needs 5 fields, got {}",
                fields.len()
            ));
        }
        let (minutes, _) = parse_field(fields[0], 0, 59, SundayWrap::Forbidden)?;
        let (hours, _) = parse_field(fields[1], 0, 23, SundayWrap::Forbidden)?;
        let (dates, dates_restricted) = parse_field(fields[2], 1, 31, SundayWrap::Forbidden)?;
        let (months, _) = parse_field(fields[3], 1, 12, SundayWrap::Forbidden)?;
        let (weekdays, weekdays_restricted) = parse_field(fields[4], 0, 7, SundayWrap::Allowed)?;
        Ok(Self {
            minutes,
            hours,
            dom: dates,
            months,
            dow: weekdays,
            dom_restricted: dates_restricted,
            dow_restricted: weekdays_restricted,
        })
    }

    /// Whether the cron expression matches a UTC minute in one timezone.
    #[must_use]
    pub fn matches(&self, utc_min: i64, zone: Zone) -> bool {
        let (_, month, day, hour, minute, weekday) = local_parts(utc_min, zone);
        let in_month = self.months.get(month as usize).copied().unwrap_or(false);
        let in_hour = self.hours.get(hour as usize).copied().unwrap_or(false);
        let in_minute = self.minutes.get(minute as usize).copied().unwrap_or(false);
        let day_of_month = self.dom.get(day as usize).copied().unwrap_or(false);
        let day_of_week = self.dow.get(weekday as usize).copied().unwrap_or(false);
        let day_matches = match (self.dom_restricted, self.dow_restricted) {
            (true, true) => day_of_month || day_of_week,
            (true, false) => day_of_month,
            (false, true) => day_of_week,
            (false, false) => true,
        };
        in_month && in_hour && in_minute && day_matches
    }
}

/// Next matching UTC minute strictly after `after_utc_min`, bounded to one year.
#[must_use]
pub fn next_cron_minute(spec: &CronSpec, zone: Zone, after_utc_min: i64) -> Option<i64> {
    let start = after_utc_min.saturating_add(1);
    for offset in 0..MAX_CRON_SEARCH_MINUTES {
        let candidate = start.saturating_add(offset);
        if spec.matches(candidate, zone) {
            return Some(candidate);
        }
    }
    None
}

/// Collect UTC minutes matching a cron expression in `(after_utc_min, now_utc_min]`.
#[must_use]
pub fn due_cron_minutes(
    spec: &CronSpec,
    zone: Zone,
    after_utc_min: i64,
    now_utc_min: i64,
) -> Vec<i64> {
    let mut due = BTreeSet::new();
    let start = after_utc_min.saturating_add(1);
    let end = now_utc_min.min(start.saturating_add(MAX_CRON_SEARCH_MINUTES));
    for minute in start..=end {
        if spec.matches(minute, zone) {
            due.insert(minute);
        }
    }
    due.into_iter().collect()
}
