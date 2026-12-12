use std::{fmt, time::Duration};

use chrono::NaiveDateTime;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};

use crate::events::time::str_to_time;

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

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ExecutionPeriod {
    #[serde(deserialize_with = "str_to_time")]
    pub from: ExecuteTime,
    #[serde(deserialize_with = "str_to_time")]
    pub to: ExecuteTime,
}

impl ExecutionPeriod {
    pub fn matches(&self, now: NaiveDateTime) -> bool {
        // for time when its less than from
        if matches!((&self.from, &self.to), (ExecuteTime::Time(f), ExecuteTime::Time(t)) if f > t) {
            self.from.lte(now) || self.to.gt(now)
        } else {
            self.from.lte(now) && self.to.gt(now)
        }
    }
}

#[cfg(test)]
mod tests {

    use chrono::NaiveTime;

    use crate::config::now;

    use super::*;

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

    #[test]
    fn test_period_list_from_yaml() {
        let event: PeriodEvent = serde_yaml::from_str(
            r#"
            - from: 9:00
              to: 12:00
            - from: 13:00
              to: 22:00
            "#,
        )
        .unwrap();
        let at = |h, m| {
            now()
                .date()
                .and_time(chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap())
        };
        for (now, expected) in [
            (at(9, 0), true),
            (at(11, 59), true),
            (at(12, 30), false),
            (at(13, 0), true),
            (at(22, 0), false),
            (at(8, 0), false),
        ] {
            assert_eq!(event.is_within_period(now), expected, "{now}");
        }
    }

    #[test]
    fn test_period_single_mapping_still_works() {
        let event: PeriodEvent =
            serde_yaml::from_str("from: 1 second ago\nto: in 1 second").unwrap();
        assert!(event.is_within_period(now()));
    }

    #[test]
    fn test_period_empty_list_is_an_error() {
        assert!(serde_yaml::from_str::<PeriodEvent>("[]").is_err());
    }
}
