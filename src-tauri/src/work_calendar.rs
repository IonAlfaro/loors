//! Working hours: which days and hours count, in which time zone, minus holidays.
//! Shared by anything that measures time in "business time" (gate SLAs today).
use jiff::civil::{Date, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use std::collections::HashSet;

/// Never walk further than this many days looking for working time (a calendar with no
/// working day would otherwise loop forever).
const MAX_DAYS: i64 = 3660;

#[derive(Debug, Clone)]
pub struct WorkCalendar {
    zone: TimeZone,
    days: [bool; 7], // Monday = 0
    start: Time,
    end: Time,
    holidays: HashSet<Date>,
}

impl WorkCalendar {
    /// `hours` is `"Mon-Fri 09:00-18:00"` (days optional, default Mon-Fri; a comma-separated
    /// list such as `"Mon,Wed-Fri 08:00-16:00"` is fine). `holidays` is a comma-separated list of
    /// `YYYY-MM-DD`; `ics` is the text of an iCalendar file whose all-day events are holidays.
    pub fn parse(zone: &str, hours: &str, holidays: &str, ics: &str) -> Result<Self, String> {
        let zone = if zone.trim().is_empty() {
            TimeZone::system()
        } else {
            TimeZone::get(zone.trim()).map_err(|_| {
                format!(
                    "Unknown time zone '{}' (use an IANA name such as Europe/Madrid)",
                    zone.trim()
                )
            })?
        };
        let hours = hours.trim();
        let (day_spec, time_spec) = match hours.rsplit_once(' ') {
            Some((days, time)) if time.contains('-') && time.contains(':') => {
                (days.trim(), time.trim())
            }
            _ if hours.contains(':') => ("", hours),
            _ => return Err("Working hours must look like 'Mon-Fri 09:00-18:00'".into()),
        };
        let (from, to) = time_spec
            .split_once('-')
            .ok_or("Working hours must look like 'Mon-Fri 09:00-18:00'")?;
        let start = parse_time(from)?;
        let end = parse_time(to)?;
        if end <= start {
            return Err("The working day must end after it starts".into());
        }
        let days = parse_days(day_spec)?;
        let mut set = HashSet::new();
        for item in holidays
            .split([',', ';', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            set.insert(
                item.parse::<Date>()
                    .map_err(|_| format!("Invalid holiday date '{item}' (use YYYY-MM-DD)"))?,
            );
        }
        set.extend(holidays_from_ics(ics));
        Ok(Self {
            zone,
            days,
            start,
            end,
            holidays: set,
        })
    }

    fn is_working_day(&self, date: Date) -> bool {
        self.days[date.weekday().to_monday_zero_offset() as usize] && !self.holidays.contains(&date)
    }

    /// The working window of `date`, as instants.
    fn window(&self, date: Date) -> Option<(Timestamp, Timestamp)> {
        if !self.is_working_day(date) {
            return None;
        }
        let open = self.zone.to_timestamp(date.to_datetime(self.start)).ok()?;
        let close = self.zone.to_timestamp(date.to_datetime(self.end)).ok()?;
        (close > open).then_some((open, close))
    }

    /// The instant at which `seconds` of working time have passed since `from`.
    pub fn add_working_seconds(&self, from_ms: u64, seconds: u64) -> u64 {
        let Ok(start) = Timestamp::from_millisecond(from_ms as i64) else {
            return from_ms;
        };
        let mut remaining = seconds as i64;
        let mut date = self.zone.to_datetime(start).date();
        for _ in 0..MAX_DAYS {
            if let Some((open, close)) = self.window(date) {
                let from = start.max(open);
                let until = close;
                if from < until {
                    let available = until.duration_since(from).as_secs();
                    if available >= remaining {
                        let at = from + SignedDuration::from_secs(remaining);
                        return at.as_millisecond().max(from_ms as i64) as u64;
                    }
                    remaining -= available;
                }
            }
            date = date.tomorrow().unwrap_or(date);
        }
        // No working time found: fall back to plain elapsed time rather than never firing.
        from_ms.saturating_add(seconds.saturating_mul(1000))
    }

    /// Working seconds between two instants.
    #[cfg(test)]
    pub fn working_seconds_between(&self, from_ms: u64, to_ms: u64) -> u64 {
        if to_ms <= from_ms {
            return 0;
        }
        let (Ok(from), Ok(to)) = (
            Timestamp::from_millisecond(from_ms as i64),
            Timestamp::from_millisecond(to_ms as i64),
        ) else {
            return 0;
        };
        let mut date = self.zone.to_datetime(from).date();
        let last = self.zone.to_datetime(to).date();
        let mut total = 0i64;
        for _ in 0..MAX_DAYS {
            if date > last {
                break;
            }
            if let Some((open, close)) = self.window(date) {
                let a = from.max(open);
                let b = to.min(close);
                if a < b {
                    total += b.duration_since(a).as_secs();
                }
            }
            date = date.tomorrow().unwrap_or(date);
        }
        total.max(0) as u64
    }
}

fn parse_time(text: &str) -> Result<Time, String> {
    let (h, m) = text
        .trim()
        .split_once(':')
        .ok_or("Times must look like 09:00")?;
    let (h, m): (i8, i8) = (
        h.trim().parse().map_err(|_| "Invalid hour")?,
        m.trim().parse().map_err(|_| "Invalid minute")?,
    );
    if h == 24 && m == 0 {
        return Time::new(23, 59, 59, 0).map_err(|_| "Invalid time".to_string());
    }
    Time::new(h, m, 0, 0).map_err(|_| format!("Invalid time '{text}'"))
}

fn parse_days(spec: &str) -> Result<[bool; 7], String> {
    if spec.trim().is_empty() {
        return Ok([true, true, true, true, true, false, false]);
    }
    let index = |name: &str| -> Result<usize, String> {
        let name = name.trim().to_ascii_lowercase();
        let weekday = match name.get(..3).unwrap_or("") {
            "mon" | "lun" => Weekday::Monday,
            "tue" | "mar" => Weekday::Tuesday,
            "wed" | "mie" | "mié" => Weekday::Wednesday,
            "thu" | "jue" => Weekday::Thursday,
            "fri" | "vie" => Weekday::Friday,
            "sat" | "sab" | "sáb" => Weekday::Saturday,
            "sun" | "dom" => Weekday::Sunday,
            _ => {
                return Err(format!(
                    "Unknown day '{name}' (use Mon, Tue, Wed, Thu, Fri, Sat, Sun)"
                ))
            }
        };
        Ok(weekday.to_monday_zero_offset() as usize)
    };
    let mut days = [false; 7];
    for part in spec.split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (index(a)?, index(b)?);
                let mut i = a;
                loop {
                    days[i] = true;
                    if i == b {
                        break;
                    }
                    i = (i + 1) % 7;
                }
            }
            None => days[index(part)?] = true,
        }
    }
    Ok(days)
}

/// All-day events (`DTSTART;VALUE=DATE:20261225` or `DTSTART:20261225`) of an iCalendar file.
fn holidays_from_ics(ics: &str) -> Vec<Date> {
    ics.lines()
        .filter_map(|line| {
            let line = line.trim();
            let value = line.strip_prefix("DTSTART")?.rsplit(':').next()?;
            (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit()))
                .then(|| {
                    format!("{}-{}-{}", &value[..4], &value[4..6], &value[6..8])
                        .parse::<Date>()
                        .ok()
                })
                .flatten()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(text: &str) -> u64 {
        text.parse::<Timestamp>().unwrap().as_millisecond() as u64
    }

    fn madrid() -> WorkCalendar {
        // 2026-12-04 is a Friday; Madrid is UTC+1 in winter.
        WorkCalendar::parse("Europe/Madrid", "Mon-Fri 09:00-18:00", "2026-12-08", "").unwrap()
    }

    #[test]
    fn working_time_skips_nights_weekends_and_holidays() {
        let cal = madrid();
        // Friday 17:00 local + 2 h: one hour that day, then Monday 09:00 + 1 h.
        let from = ms("2026-12-04T16:00:00Z");
        assert_eq!(
            cal.add_working_seconds(from, 2 * 3600),
            ms("2026-12-07T09:00:00Z")
        );
        // Monday 17:00 local + 2 h: Tuesday 08 is a holiday, so it lands on Wednesday 10:00 local.
        let from = ms("2026-12-07T16:00:00Z");
        assert_eq!(
            cal.add_working_seconds(from, 2 * 3600),
            ms("2026-12-09T09:00:00Z")
        );
        // Inside the day it is plain elapsed time.
        let from = ms("2026-12-04T09:00:00Z");
        assert_eq!(
            cal.add_working_seconds(from, 3600),
            ms("2026-12-04T10:00:00Z")
        );
        // Asked on a Saturday: counting starts Monday 09:00 local.
        let from = ms("2026-12-05T12:00:00Z");
        assert_eq!(
            cal.add_working_seconds(from, 600),
            ms("2026-12-07T08:10:00Z")
        );
    }

    #[test]
    fn elapsed_working_time_matches_adding() {
        let cal = madrid();
        let from = ms("2026-12-04T16:00:00Z");
        let to = cal.add_working_seconds(from, 5 * 3600);
        assert_eq!(cal.working_seconds_between(from, to), 5 * 3600);
        assert_eq!(
            cal.working_seconds_between(ms("2026-12-05T00:00:00Z"), ms("2026-12-06T23:00:00Z")),
            0,
            "a weekend"
        );
        assert_eq!(cal.working_seconds_between(to, from), 0);
    }

    #[test]
    fn spring_forward_keeps_the_local_working_hours() {
        // 2027-03-28: Madrid moves from UTC+1 to UTC+2 (a Sunday); Monday 09:00 local is 07:00Z, so 30 min Friday + 30 min Monday ends 07:30Z.
        let cal = WorkCalendar::parse("Europe/Madrid", "Mon-Fri 09:00-18:00", "", "").unwrap();
        assert_eq!(
            cal.add_working_seconds(ms("2027-03-26T16:30:00Z"), 3600),
            ms("2027-03-29T07:30:00Z")
        );
    }

    #[test]
    fn the_description_is_checked_and_ics_holidays_count() {
        assert!(WorkCalendar::parse("Nowhere/City", "09:00-18:00", "", "").is_err());
        assert!(WorkCalendar::parse("UTC", "Mon-Fri 18:00-09:00", "", "").is_err());
        assert!(WorkCalendar::parse("UTC", "Funday 09:00-18:00", "", "").is_err());
        assert!(WorkCalendar::parse("UTC", "09:00-18:00", "12/25", "").is_err());
        let ics = "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261207\r\nSUMMARY:Bridge\r\nEND:VEVENT\r\n";
        let cal = WorkCalendar::parse("UTC", "Mon-Fri 09:00-18:00", "", ics).unwrap();
        // Friday 17:00 + 2 h skips the Monday holiday and lands Tuesday 10:00.
        assert_eq!(
            cal.add_working_seconds(ms("2026-12-04T17:00:00Z"), 2 * 3600),
            ms("2026-12-08T10:00:00Z")
        );
        let weekend = WorkCalendar::parse("UTC", "Sat,Sun 10:00-12:00", "", "").unwrap();
        assert_eq!(
            weekend.add_working_seconds(ms("2026-12-04T09:00:00Z"), 60),
            ms("2026-12-05T10:01:00Z")
        );
        // No working day at all falls back to plain time instead of hanging.
        let never =
            WorkCalendar::parse("UTC", "Mon 09:00-10:00", "2026-12-07,2026-12-14", "").unwrap();
        let _ = never.add_working_seconds(ms("2026-12-04T09:00:00Z"), 60);
    }
}
