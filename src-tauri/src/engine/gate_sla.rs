//! Service levels of a Human Gate: a reminder, an escalation to someone else and the expiry,
//! optionally counted in working time (see `work_calendar`).
use crate::work_calendar::WorkCalendar;

#[derive(Debug, Clone)]
pub struct GateSla {
    pub remind_after_ms: Option<u64>,
    pub escalate_after_ms: Option<u64>,
    /// Extra recipients of the escalation (an e-mail list); empty = same as the reminder.
    pub escalate_to: Vec<String>,
    pub calendar: Option<WorkCalendar>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlaStage {
    Reminder,
    Escalated,
}

impl SlaStage {
    pub fn name(self) -> &'static str {
        match self {
            SlaStage::Reminder => "reminder",
            SlaStage::Escalated => "escalated",
        }
    }
}

fn minutes_to_ms(minutes: f64) -> Option<u64> {
    (minutes.is_finite() && minutes > 0.0).then(|| (minutes * 60_000.0).round().max(1.0) as u64)
}

impl GateSla {
    /// `number` reads a numeric config key, `text` a string one.
    pub fn from_config(
        number: impl Fn(&str) -> Option<f64>,
        text: impl Fn(&str) -> String,
    ) -> Result<Self, String> {
        let remind_after_ms = number("remindAfterMinutes").and_then(minutes_to_ms);
        let escalate_after_ms = number("escalateAfterMinutes").and_then(minutes_to_ms);
        if let (Some(remind), Some(escalate)) = (remind_after_ms, escalate_after_ms) {
            if escalate <= remind {
                return Err("escalateAfterMinutes must be later than remindAfterMinutes".into());
            }
        }
        let hours = text("businessHours");
        let calendar = if hours.trim().is_empty() {
            None
        } else {
            let ics = match text("holidaysFile").trim() {
                "" => String::new(),
                path => std::fs::read_to_string(path)
                    .map_err(|e| format!("Cannot read holidaysFile: {e}"))?,
            };
            Some(WorkCalendar::parse(
                &text("timeZone"),
                &hours,
                &text("holidays"),
                &ics,
            )?)
        };
        let escalate_to = text("escalateEmailTo")
            .split([',', ';'])
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
        Ok(Self {
            remind_after_ms,
            escalate_after_ms,
            escalate_to,
            calendar,
        })
    }

    /// When `ms` after `from_ms` is: working time with a calendar, plain time without.
    pub fn instant_after(&self, from_ms: u64, ms: u64) -> u64 {
        match &self.calendar {
            // The calendar counts whole seconds; the sub-second remainder is irrelevant to a service level.
            Some(calendar) => calendar.add_working_seconds(from_ms, ms / 1000),
            None => from_ms.saturating_add(ms),
        }
    }

    pub fn remind_at(&self, created_ms: u64) -> Option<u64> {
        self.remind_after_ms
            .map(|s| self.instant_after(created_ms, s))
    }

    pub fn escalate_at(&self, created_ms: u64) -> Option<u64> {
        self.escalate_after_ms
            .map(|s| self.instant_after(created_ms, s))
    }
}

/// What is due now. An escalation that is due wins over a reminder that is also due (for example
/// after a long downtime), and each stage is returned once: `reminded`/`escalated` say what went out.
pub fn due_stage(
    now_ms: u64,
    remind_at: Option<u64>,
    escalate_at: Option<u64>,
    reminded: bool,
    escalated: bool,
) -> Option<SlaStage> {
    if !escalated && escalate_at.is_some_and(|at| now_ms >= at) {
        return Some(SlaStage::Escalated);
    }
    if !reminded && !escalated && remind_at.is_some_and(|at| now_ms >= at) {
        return Some(SlaStage::Reminder);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sla(config: &[(&str, &str)]) -> Result<GateSla, String> {
        let map: HashMap<String, String> = config
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        GateSla::from_config(
            |k| map.get(k).and_then(|v| v.parse().ok()),
            |k| map.get(k).cloned().unwrap_or_default(),
        )
    }

    #[test]
    fn the_stages_are_due_in_order_and_only_once() {
        assert_eq!(due_stage(5, Some(10), Some(20), false, false), None);
        assert_eq!(
            due_stage(10, Some(10), Some(20), false, false),
            Some(SlaStage::Reminder)
        );
        assert_eq!(
            due_stage(15, Some(10), Some(20), true, false),
            None,
            "already reminded"
        );
        assert_eq!(
            due_stage(20, Some(10), Some(20), true, false),
            Some(SlaStage::Escalated)
        );
        assert_eq!(due_stage(99, Some(10), Some(20), true, true), None);
        // After downtime both are overdue: escalate straight away, do not send the reminder first.
        assert_eq!(
            due_stage(99, Some(10), Some(20), false, false),
            Some(SlaStage::Escalated)
        );
        assert_eq!(due_stage(99, None, None, false, false), None);
    }

    #[test]
    fn the_configuration_is_read_and_checked() {
        let s = sla(&[
            ("remindAfterMinutes", "30"),
            ("escalateAfterMinutes", "120"),
            ("escalateEmailTo", "boss@corp.com; deputy@corp.com"),
        ])
        .unwrap();
        assert_eq!(
            (s.remind_after_ms, s.escalate_after_ms),
            (Some(1_800_000), Some(7_200_000))
        );
        assert_eq!(s.escalate_to, ["boss@corp.com", "deputy@corp.com"]);
        assert_eq!(s.remind_at(1_000), Some(1_000 + 1_800_000));
        assert!(sla(&[("remindAfterMinutes", "60"), ("escalateAfterMinutes", "30")]).is_err());
        assert!(sla(&[("businessHours", "Mon-Fri 18:00-09:00")]).is_err());
        assert_eq!(
            sla(&[("remindAfterMinutes", "0")]).unwrap().remind_after_ms,
            None
        );
    }

    #[test]
    fn a_calendar_makes_the_deadlines_count_working_time() {
        let s = sla(&[
            ("remindAfterMinutes", "120"),
            ("businessHours", "Mon-Fri 09:00-18:00"),
            ("timeZone", "UTC"),
        ])
        .unwrap();
        let friday_17 = "2026-12-04T17:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond() as u64;
        let monday_10 = "2026-12-07T10:00:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_millisecond() as u64;
        assert_eq!(s.remind_at(friday_17), Some(monday_10));
    }
}
