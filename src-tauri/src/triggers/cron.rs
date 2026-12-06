//! Pure-Rust 5-field UTC cron parser and next-run calculator (no external crates).
//!
//! Format: `minute hour day-of-month month day-of-week`
//! - `minute`: 0..=59
//! - `hour`: 0..=23
//! - `day-of-month`: 1..=31
//! - `month`: 1..=12
//! - `day-of-week`: 0..=6 (0 = Sunday; 7 is accepted as an alias for Sunday)
//!
//! Supported syntax per field: `*`, `*/step`, `n`, `a-b`, `a-b/step`, comma lists.
//! Supported shorthands: `@hourly`, `@daily`, `@midnight`, `@weekly`, `@monthly`.

#[derive(Debug, Clone, PartialEq, Eq)]
struct CronField {
    allowed: Vec<bool>,
    min: u32,
    wildcard: bool,
}

impl CronField {
    fn parse(raw: &str, min: u32, max: u32, allow_sunday_seven: bool) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Empty cron field".into());
        }
        let len = (max - min + 1) as usize;
        let mut allowed = vec![false; len];
        let wildcard = trimmed.starts_with('*');

        for part in trimmed.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err(format!("Invalid empty item in cron field '{raw}'"));
            }
            let (range_str, step) = match part.split_once('/') {
                Some((lhs, rhs)) => {
                    let s: u32 = rhs
                        .trim()
                        .parse()
                        .map_err(|_| format!("Invalid cron step '{rhs}' in '{raw}'"))?;
                    if s == 0 {
                        return Err(format!("Cron step must be > 0 in '{raw}'"));
                    }
                    (lhs.trim(), s)
                }
                None => (part, 1u32),
            };

            let (start, end) = if range_str == "*" {
                (min, max)
            } else if let Some((a_str, b_str)) = range_str.split_once('-') {
                let a = parse_value(a_str, min, max, allow_sunday_seven)?;
                let b = parse_value(b_str, min, max, allow_sunday_seven)?;
                if a > b {
                    return Err(format!("Cron range start > end in '{part}'"));
                }
                (a, b)
            } else {
                let v = parse_value(range_str, min, max, allow_sunday_seven)?;
                if part.contains('/') {
                    // Standard cron: `5/15` means starting at 5 every 15 until max.
                    (v, max)
                } else {
                    (v, v)
                }
            };

            let mut v = start;
            while v <= end {
                let normalized = if allow_sunday_seven && v == 7 { 0 } else { v };
                let idx = (normalized - min) as usize;
                if idx < allowed.len() {
                    allowed[idx] = true;
                }
                match v.checked_add(step) {
                    Some(next) => v = next,
                    None => break,
                }
            }
        }

        if !allowed.iter().any(|&b| b) {
            return Err(format!("Cron field '{raw}' matches no values"));
        }
        Ok(Self {
            allowed,
            min,
            wildcard,
        })
    }

    fn matches(&self, value: u32) -> bool {
        value
            .checked_sub(self.min)
            .and_then(|idx| self.allowed.get(idx as usize))
            .copied()
            .unwrap_or(false)
    }
}

fn parse_value(raw: &str, min: u32, max: u32, allow_sunday_seven: bool) -> Result<u32, String> {
    let v: u32 = raw
        .trim()
        .parse()
        .map_err(|_| format!("Invalid cron number '{raw}'"))?;
    let upper = if allow_sunday_seven { 7 } else { max };
    if v < min || v > upper {
        return Err(format!("Cron value {v} out of bounds ({min}..={upper})"));
    }
    Ok(v)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    raw: String,
    minute: CronField,
    hour: CronField,
    dom: CronField,
    month: CronField,
    dow: CronField,
    /// IANA zone the fields are read in; `None` means UTC.
    tz: Option<(String, jiff::tz::TimeZone)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UtcDateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub dow: u32,
}

impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let trimmed = expr.trim();
        let expanded = match trimmed.to_ascii_lowercase().as_str() {
            "@hourly" => "0 * * * *",
            "@daily" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            _ => trimmed,
        };
        let parts: Vec<&str> = expanded.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!(
                "Invalid cron expression '{expr}': expected 5 fields (min hour dom month dow) or @hourly/@daily/@weekly/@monthly"
            ));
        }
        Ok(Self {
            raw: trimmed.to_string(),
            minute: CronField::parse(parts[0], 0, 59, false)?,
            hour: CronField::parse(parts[1], 0, 23, false)?,
            dom: CronField::parse(parts[2], 1, 31, false)?,
            month: CronField::parse(parts[3], 1, 12, false)?,
            dow: CronField::parse(parts[4], 0, 6, true)?,
            tz: None,
        })
    }

    /// Reads the schedule in an IANA time zone (`Europe/Madrid`) instead of UTC. An empty name or
    /// `UTC` keeps UTC. Wall-clock times that do not exist (the hour skipped when clocks go
    /// forward) run at the next valid time; times that happen twice (clocks going back) run once.
    pub fn with_timezone(mut self, name: &str) -> Result<Self, String> {
        let name = name.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("utc") || name.eq_ignore_ascii_case("z") {
            self.tz = None;
            return Ok(self);
        }
        let zone = jiff::tz::TimeZone::get(name).map_err(|_| {
            format!("Unknown time zone '{name}' (use an IANA name such as Europe/Madrid)")
        })?;
        self.tz = Some((name.to_string(), zone));
        Ok(self)
    }

    /// Name of the zone the schedule is read in.
    pub fn timezone_name(&self) -> &str {
        self.tz.as_ref().map_or("UTC", |(name, _)| name.as_str())
    }

    pub fn expr(&self) -> &str {
        &self.raw
    }

    /// Returns the next Unix timestamp (in seconds, on an exact minute boundary) strictly greater
    /// than `now_epoch_secs` at which the schedule fires, reading its fields in the schedule's time
    /// zone. Searches up to 8 years ahead (handles leap years).
    pub fn next_after(&self, now_epoch_secs: u64) -> Option<u64> {
        let Some((_, zone)) = &self.tz else {
            return self.next_after_wall(now_epoch_secs);
        };
        let offset_at = |instant: u64| -> i64 {
            jiff::Timestamp::from_second(instant as i64)
                .map(|t| zone.to_offset(t).seconds() as i64)
                .unwrap_or(0)
        };
        // Search on the wall clock (local time written as if it were UTC), then map back to an instant.
        let mut wall = (now_epoch_secs as i64 + offset_at(now_epoch_secs)).max(0) as u64;
        for _ in 0..16 {
            let found = self.next_after_wall(wall)?;
            let dt = epoch_to_utc(found);
            let civil = jiff::civil::DateTime::new(
                dt.year as i16,
                dt.month as i8,
                dt.day as i8,
                dt.hour as i8,
                dt.minute as i8,
                0,
                0,
            )
            .ok()?;
            let instant = zone.to_timestamp(civil).ok()?.as_second();
            if instant > now_epoch_secs as i64 {
                return Some(instant as u64);
            }
            wall = found;
        }
        None
    }

    fn next_after_wall(&self, now_epoch_secs: u64) -> Option<u64> {
        let mut ts = (now_epoch_secs / 60).saturating_add(1).saturating_mul(60);
        let limit = ts.saturating_add(8 * 366 * 86_400);

        while ts <= limit {
            let dt = epoch_to_utc(ts);
            if !self.month.matches(dt.month) {
                let (next_year, next_month) = if dt.month == 12 {
                    (dt.year + 1, 1)
                } else {
                    (dt.year, dt.month + 1)
                };
                ts = utc_to_epoch(next_year, next_month, 1, 0, 0)?;
                continue;
            }
            let day_ok = if !self.dom.wildcard && !self.dow.wildcard {
                self.dom.matches(dt.day) || self.dow.matches(dt.dow)
            } else {
                self.dom.matches(dt.day) && self.dow.matches(dt.dow)
            };
            if !day_ok {
                let next_day = (ts / 86_400).saturating_add(1).saturating_mul(86_400);
                ts = next_day;
                continue;
            }
            if !self.hour.matches(dt.hour) {
                let next_hour = (ts / 3600).saturating_add(1).saturating_mul(3600);
                ts = next_hour;
                continue;
            }
            if self.minute.matches(dt.minute) {
                return Some(ts);
            }
            ts = ts.saturating_add(60);
        }
        None
    }
}

/// Howard Hinnant civil-from-days algorithm for UTC Unix epoch seconds.
pub fn epoch_to_utc(epoch_secs: u64) -> UtcDateTime {
    let days = (epoch_secs / 86_400) as i64;
    let rem = (epoch_secs % 86_400) as u32;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    // 1970-01-01 was Thursday (4); Sunday = 0.
    let dow = (days + 4).rem_euclid(7) as u32;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;

    UtcDateTime {
        year,
        month,
        day,
        hour,
        minute,
        dow,
    }
}

/// Inverse civil-to-days algorithm (Howard Hinnant) returning UTC Unix epoch seconds.
pub fn utc_to_epoch(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Option<u64> {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    if days < 0 {
        return None;
    }
    let secs = (days as u64)
        .checked_mul(86_400)?
        .checked_add(u64::from(hour) * 3600)?
        .checked_add(u64::from(minute) * 60)?;
    Some(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_roundtrip_and_weekday_accuracy() {
        // 2026-12-02 13:27 UTC is a Wednesday (dow = 3).
        let ts = utc_to_epoch(2026, 12, 2, 13, 27).unwrap();
        let dt = epoch_to_utc(ts);
        assert_eq!(
            dt,
            UtcDateTime {
                year: 2026,
                month: 12,
                day: 2,
                hour: 13,
                minute: 27,
                dow: 3,
            }
        );
        // 1970-01-01 00:00 UTC was Thursday (dow = 4).
        let epoch0 = epoch_to_utc(0);
        assert_eq!(
            (epoch0.year, epoch0.month, epoch0.day, epoch0.dow),
            (1970, 1, 1, 4)
        );
    }

    #[test]
    fn cron_computes_hourly_step_and_leap_day_schedules() {
        let hourly = CronSchedule::parse("@hourly").unwrap();
        let base = utc_to_epoch(2026, 12, 2, 13, 27).unwrap();
        let next = hourly.next_after(base).unwrap();
        assert_eq!(next, utc_to_epoch(2026, 12, 2, 14, 0).unwrap());

        let every_15 = CronSchedule::parse("*/15 * * * *").unwrap();
        assert_eq!(
            every_15.next_after(base).unwrap(),
            utc_to_epoch(2026, 12, 2, 13, 30).unwrap()
        );

        let weekdays_9am = CronSchedule::parse("0 9 * * 1-5").unwrap();
        // 2026-12-04 is Friday; after 09:00 it must skip Sat/Sun to Monday 2026-12-07 09:00.
        let fri_after = utc_to_epoch(2026, 12, 4, 9, 0).unwrap();
        let stepped_weekdays = CronSchedule::parse("0 9 */1 * 1-5").unwrap();
        assert_eq!(
            stepped_weekdays.next_after(fri_after),
            weekdays_9am.next_after(fri_after)
        );
        assert_eq!(
            weekdays_9am.next_after(fri_after).unwrap(),
            utc_to_epoch(2026, 12, 7, 9, 0).unwrap()
        );

        // Leap day: 2026 -> next is 2028-02-29 00:00 UTC.
        let leap = CronSchedule::parse("0 0 29 2 *").unwrap();
        assert_eq!(
            leap.next_after(base).unwrap(),
            utc_to_epoch(2028, 2, 29, 0, 0).unwrap()
        );

        // Sunday alias 7 works.
        let sun = CronSchedule::parse("30 8 * * 7").unwrap();
        assert_eq!(
            sun.next_after(fri_after).unwrap(),
            utc_to_epoch(2026, 12, 6, 8, 30).unwrap()
        );
    }

    #[test]
    fn cron_rejects_invalid_expressions() {
        for bad in [
            "",
            "* * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "*/0 * * * *",
            "10-5 * * * *",
            "@everywhere",
        ] {
            assert!(
                CronSchedule::parse(bad).is_err(),
                "accepted invalid cron '{bad}'"
            );
        }
    }

    fn ts(text: &str) -> u64 {
        text.parse::<jiff::Timestamp>().unwrap().as_second() as u64
    }

    fn madrid(expr: &str) -> CronSchedule {
        CronSchedule::parse(expr)
            .unwrap()
            .with_timezone("Europe/Madrid")
            .unwrap()
    }

    #[test]
    fn a_schedule_in_a_time_zone_follows_local_time_across_daylight_saving() {
        let daily = madrid("0 9 * * *");
        assert_eq!(daily.timezone_name(), "Europe/Madrid");
        // Winter (UTC+1) and summer (UTC+2): always 09:00 on the wall clock.
        assert_eq!(
            daily.next_after(ts("2024-03-15T00:00:00Z")),
            Some(ts("2024-03-15T08:00:00Z"))
        );
        assert_eq!(
            daily.next_after(ts("2024-04-01T00:00:00Z")),
            Some(ts("2024-04-01T07:00:00Z"))
        );
        // Strictly after: at 09:00 local the next one is tomorrow.
        assert_eq!(
            daily.next_after(ts("2024-04-01T07:00:00Z")),
            Some(ts("2024-04-02T07:00:00Z"))
        );
        // UTC schedules are unchanged.
        let utc = CronSchedule::parse("0 9 * * *").unwrap();
        assert_eq!(
            (
                utc.timezone_name(),
                utc.next_after(ts("2024-04-01T00:00:00Z"))
            ),
            ("UTC", Some(ts("2024-04-01T09:00:00Z")))
        );
    }

    #[test]
    fn a_local_time_that_does_not_exist_runs_once_and_one_that_repeats_runs_once() {
        let night = madrid("30 2 * * *");
        // 2024-03-31: clocks jump from 02:00 to 03:00, so 02:30 does not exist; it runs at 03:30 local.
        assert_eq!(
            night.next_after(ts("2024-03-30T12:00:00Z")),
            Some(ts("2024-03-31T01:30:00Z"))
        );
        assert_eq!(
            night.next_after(ts("2024-03-31T01:30:00Z")),
            Some(ts("2024-04-01T00:30:00Z"))
        );
        // 2024-10-27: 02:30 happens twice (00:30Z and 01:30Z); only the first one fires.
        assert_eq!(
            night.next_after(ts("2024-10-26T12:00:00Z")),
            Some(ts("2024-10-27T00:30:00Z"))
        );
        assert_eq!(
            night.next_after(ts("2024-10-27T00:30:00Z")),
            Some(ts("2024-10-28T01:30:00Z"))
        );
    }

    #[test]
    fn unknown_time_zones_are_rejected_and_utc_aliases_are_accepted() {
        let base = CronSchedule::parse("0 * * * *").unwrap();
        assert!(base
            .clone()
            .with_timezone("Mars/Olympus")
            .unwrap_err()
            .contains("Unknown time zone"));
        assert_eq!(
            base.clone().with_timezone("utc").unwrap().timezone_name(),
            "UTC"
        );
        assert_eq!(base.with_timezone("").unwrap().timezone_name(), "UTC");
    }
}
