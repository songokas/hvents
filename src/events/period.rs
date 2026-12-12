use std::{fmt, time::Duration};

use chrono::{Datelike, Days, NaiveDateTime, Timelike, Weekday};
use human_date_parser::ParseError;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};

use crate::events::days::{DaySet, split_day_prefix};

use super::time::ExecuteTime;

pub const COOL_DOWN_DURATION: Duration = Duration::from_millis(3000);
pub const EXECUTION_PERIOD: Duration = Duration::from_millis(1000);

/// Passes the event only while one of the configured windows is active
#[derive(Debug, Clone, Serialize)]
pub struct PeriodEvent(Vec<ExecutionPeriod>);

impl PeriodEvent {
    pub fn new(period: ExecutionPeriod) -> Self {
        Self(vec![period])
    }

    pub fn is_within_period(&self, now: NaiveDateTime) -> bool {
        self.0.iter().any(|p| p.matches(now))
    }

    pub fn reset(mut self) -> Self {
        for period in &mut self.0 {
            period.from = period.from.clone().reset();
            period.to = period.to.clone().reset();
        }
        self
    }
}

impl fmt::Display for PeriodEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.0.iter().enumerate() {
            if i > 0 {
                write!(f, "; ")?;
            }
            write!(f, "from={} to={}", p.from, p.to)?;
            if let Some(to_day) = p.to_day {
                write!(f, " to_day={to_day}")?;
            }
            if p.days != DaySet::ALL {
                write!(f, " days={:?}", p.days)?;
            }
        }
        Ok(())
    }
}

/// Accepts one `from`/`to` mapping or a list of them, keeping the original
/// parse error of a window instead of a generic "no variant matched"
impl<'de> Deserialize<'de> for PeriodEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PeriodVisitor;

        impl<'de> Visitor<'de> for PeriodVisitor {
            type Value = PeriodEvent;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "a period with from and to or a list of periods")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                ExecutionPeriod::deserialize(MapAccessDeserializer::new(map)).map(PeriodEvent::new)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut periods = Vec::new();
                while let Some(period) = seq.next_element()? {
                    periods.push(period);
                }
                if periods.is_empty() {
                    return Err(de::Error::custom("period list can not be empty"));
                }
                Ok(PeriodEvent(periods))
            }
        }

        deserializer.deserialize_any(PeriodVisitor)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "RawPeriod")]
pub struct ExecutionPeriod {
    pub days: DaySet,
    /// Day `to` falls on when the period spans days (`mon 10:00` to `fri 20:00`),
    /// `days` is then the single day of `from`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_day: Option<Weekday>,
    pub from: ExecuteTime,
    pub to: ExecuteTime,
}

#[derive(Deserialize)]
struct RawPeriod {
    from: String,
    to: String,
}

impl TryFrom<RawPeriod> for ExecutionPeriod {
    type Error = ParseError;

    fn try_from(raw: RawPeriod) -> Result<Self, Self::Error> {
        Self::parse(&raw.from, &raw.to)
    }
}

impl ExecutionPeriod {
    /// Window on every day
    pub fn new(from: ExecuteTime, to: ExecuteTime) -> Self {
        Self {
            days: DaySet::ALL,
            to_day: None,
            from,
            to,
        }
    }

    /// `from` may start with days (`mon-fri 9:00`) which `to` inherits for a
    /// window on each of those days. A single day in both (`mon 10:00` to
    /// `fri 20:00`) makes one period spanning from the first to the second.
    /// Days require clock times.
    pub fn parse(from: &str, to: &str) -> Result<Self, ParseError> {
        let (days, from) = match split_day_prefix(from)? {
            Some((days, rest)) => (Some(days), rest),
            None => (None, from),
        };
        let (to_days, to) = match split_day_prefix(to)? {
            Some((days, rest)) => (Some(days), rest),
            None => (None, to),
        };

        let (from, to): (ExecuteTime, ExecuteTime) = (from.parse()?, to.parse()?);
        let clock_times = matches!((&from, &to), (ExecuteTime::Time(_), ExecuteTime::Time(_)));
        if (days.is_some() || to_days.is_some()) && !clock_times {
            return Err(ParseError::InvalidFormat);
        }

        let to_day = match to_days {
            None => None,
            Some(to_days) => {
                // spanning needs exactly one day on each side
                let from_is_single = days.and_then(DaySet::single).is_some();
                match (from_is_single, to_days.single()) {
                    (true, Some(day)) => Some(day),
                    _ => return Err(ParseError::InvalidFormat),
                }
            }
        };

        Ok(Self {
            days: days.unwrap_or(DaySet::ALL),
            to_day,
            from,
            to,
        })
    }

    pub fn matches(&self, now: NaiveDateTime) -> bool {
        let (ExecuteTime::Time((from, _)), ExecuteTime::Time((to, _))) = (&self.from, &self.to)
        else {
            return self.from.lte(now) && self.to.gt(now);
        };

        if let Some(to_day) = self.to_day {
            return self.spans(now, to_day, *from, *to);
        }

        let time = now.time();
        let today = self.days.contains(now.weekday());
        if from > to {
            // crossing midnight, the early hours belong to the day the window started
            let yesterday = now
                .date()
                .checked_sub_days(Days::new(1))
                .is_some_and(|d| self.days.contains(d.weekday()));
            (today && time >= *from) || (yesterday && time < *to)
        } else {
            today && time >= *from && time < *to
        }
    }

    /// Position inside the week decides, so the period can wrap over Sunday
    fn spans(
        &self,
        now: NaiveDateTime,
        to_day: Weekday,
        from: chrono::NaiveTime,
        to: chrono::NaiveTime,
    ) -> bool {
        let position = |day: Weekday, time: chrono::NaiveTime| {
            day.num_days_from_monday() * 86_400 + time.num_seconds_from_midnight()
        };
        let Some(from_day) = self.days.single() else {
            return false;
        };
        let (start, end) = (position(from_day, from), position(to_day, to));
        let now = position(now.weekday(), now.time());
        if start <= end {
            now >= start && now < end
        } else {
            now >= start || now < end
        }
    }
}

#[cfg(test)]
mod tests {

    use chrono::NaiveTime;

    use crate::config::now;

    use super::*;

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    // 2026-12-14 is a Monday
    #[test]
    fn test_period_list_from_yaml() {
        let event: PeriodEvent = serde_yaml::from_str(
            r#"
            - from: mon-fri 9:00
              to: 22:00
            - from: sat 11:00
              to: 22:00
            "#,
        )
        .unwrap();
        for (now, expected) in [
            ("2026-12-14 09:00:00", true),
            ("2026-12-14 08:59:00", false),
            ("2026-12-14 22:00:00", false),
            ("2026-12-19 10:59:00", false),
            ("2026-12-19 11:00:00", true),
            ("2026-12-20 12:00:00", false),
        ] {
            assert_eq!(event.is_within_period(dt(now)), expected, "{now}");
        }
    }

    #[test]
    fn test_period_single_mapping_with_old_values() {
        let event: PeriodEvent =
            serde_yaml::from_str("from: 1 second ago\nto: in 1 second").unwrap();
        assert!(event.is_within_period(now()));
        let event: PeriodEvent = serde_yaml::from_str("from: tomorrow\nto: tomorrow").unwrap();
        assert!(!event.is_within_period(now()));
    }

    #[test]
    fn test_period_midnight_crossing_with_days() {
        let event: PeriodEvent = serde_yaml::from_str("from: sun 22:00\nto: 3:00").unwrap();
        for (now, expected) in [
            ("2026-12-20 23:00:00", true),
            ("2026-12-21 01:00:00", true),
            ("2026-12-20 01:00:00", false),
            ("2026-12-21 23:00:00", false),
        ] {
            assert_eq!(event.is_within_period(dt(now)), expected, "{now}");
        }
    }

    #[test]
    fn test_period_spanning_days() {
        let event: PeriodEvent = serde_yaml::from_str("from: mon 10:00\nto: fri 20:00").unwrap();
        // 2026-12-14 is a Monday
        for (now, expected) in [
            ("2026-12-14 09:59:00", false),
            ("2026-12-14 10:00:00", true),
            // the nights in between belong to the period
            ("2026-12-16 03:00:00", true),
            ("2026-12-18 19:59:00", true),
            ("2026-12-18 20:00:00", false),
            ("2026-12-19 12:00:00", false),
            ("2026-12-20 12:00:00", false),
        ] {
            assert_eq!(event.is_within_period(dt(now)), expected, "{now}");
        }
    }

    #[test]
    fn test_period_spanning_days_wraps_the_week() {
        let event: PeriodEvent = serde_yaml::from_str("from: fri 20:00\nto: mon 8:00").unwrap();
        for (now, expected) in [
            ("2026-12-18 19:59:00", false),
            ("2026-12-18 20:00:00", true),
            ("2026-12-19 12:00:00", true),
            ("2026-12-21 07:59:00", true),
            ("2026-12-21 08:00:00", false),
            ("2026-12-23 12:00:00", false),
        ] {
            assert_eq!(event.is_within_period(dt(now)), expected, "{now}");
        }
    }

    #[test]
    fn test_period_day_prefix_errors() {
        for yaml in [
            "from: mon-fri tomorrow\nto: 22:00",
            // a day in `to` needs a single day in `from`, and clock times
            "from: mon-fri 10:00\nto: fri 20:00",
            "from: 10:00\nto: fri 20:00",
            "from: mon 10:00\nto: mon-fri 20:00",
            "from: mon 10:00\nto: fri tomorrow",
        ] {
            assert!(serde_yaml::from_str::<PeriodEvent>(yaml).is_err(), "{yaml}");
        }
    }

    #[test]
    fn test_execution_within_period_from_json() {
        let data = [
            ("a second ago", "in 2 minutes", now(), true),
            ("a second ago", "in 2 hours", now(), true),
            ("today", "tomorrow", now(), true),
            (
                "22:00",
                "23:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(22, 0, 0).unwrap()),
                true,
            ),
            (
                "22:00",
                "23:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(22, 59, 59).unwrap()),
                true,
            ),
            (
                "22:00",
                "3:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(22, 0, 0).unwrap()),
                true,
            ),
            (
                "22:00",
                "3:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(2, 59, 59).unwrap()),
                true,
            ),
            (
                "22:00",
                "3:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(3, 0, 0).unwrap()),
                false,
            ),
            (
                "22:00",
                "3:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(21, 59, 59).unwrap()),
                false,
            ),
            (
                "22:00",
                "3:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(17, 0, 0).unwrap()),
                false,
            ),
        ];
        for (from, to, now, expected) in data {
            let time_event: PeriodEvent =
                serde_json::from_str(&format!(r#"{{"from":"{from}", "to":"{to}"}}"#)).unwrap();
            assert_eq!(
                time_event.is_within_period(now),
                expected,
                "{from} {to} {time_event:?} {now}"
            );
        }
    }
}
