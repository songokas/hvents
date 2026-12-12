use std::{fmt, time::Duration};

use chrono::NaiveDateTime;
use log::warn;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::Value;

use crate::events::{
    days::has_day_list_prefix,
    opening_hours::{HoursWindow, parse_hours},
    time::str_to_time,
};
use crate::resolve::{ResolveContext, is_path, lookup};

use super::time::ExecuteTime;

pub const COOL_DOWN_DURATION: Duration = Duration::from_millis(3000);
pub const EXECUTION_PERIOD: Duration = Duration::from_millis(1000);

/// One way of defining when the event is allowed
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum PeriodWindow {
    /// `from`/`to` date and time expressions, parsed once
    Instants(ExecutionPeriod),
    /// Opening hours string such as `mon-fri 6:30-21:00`
    Hours(HoursWindow),
    /// A path (`data.hours`) to an opening hours string, looked up when the event runs
    Path(String),
}

impl PeriodWindow {
    fn matches(&self, now: NaiveDateTime) -> bool {
        match self {
            Self::Instants(p) => p.matches(now),
            Self::Hours(h) => h.matches(now),
            Self::Path(_) => false,
        }
    }

    fn matches_with(&self, now: NaiveDateTime, ctx: &ResolveContext) -> bool {
        let Self::Path(path) = self else {
            return self.matches(now);
        };
        let Some(Value::String(hours)) = lookup(path, ctx) else {
            warn!("Period {path} is not set, event is not allowed");
            return false;
        };
        match parse_hours(&hours) {
            Ok(windows) => windows.iter().any(|w| w.matches(now)),
            Err(e) => {
                warn!("Period {path} is not valid, event is not allowed: {e}");
                false
            }
        }
    }
}

/// Passes the event only while one of the configured windows is active
#[derive(Debug, Clone, Serialize)]
pub struct PeriodEvent(Vec<PeriodWindow>);

impl PeriodEvent {
    pub fn new(period: ExecutionPeriod) -> Self {
        Self(vec![PeriodWindow::Instants(period)])
    }

    pub fn is_within_period(&self, now: NaiveDateTime) -> bool {
        self.0.iter().any(|p| p.matches(now))
    }

    /// Like `is_within_period` and also looks up windows that are a path
    pub fn is_within_period_with(&self, now: NaiveDateTime, ctx: &ResolveContext) -> bool {
        self.0.iter().any(|p| p.matches_with(now, ctx))
    }

    pub fn reset(mut self) -> Self {
        for window in &mut self.0 {
            if let PeriodWindow::Instants(period) = window {
                period.from = period.from.clone().reset();
                period.to = period.to.clone().reset();
            }
        }
        self
    }
}

impl fmt::Display for PeriodEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, window) in self.0.iter().enumerate() {
            if i > 0 {
                write!(f, "; ")?;
            }
            match window {
                PeriodWindow::Instants(p) => write!(f, "from={} to={}", p.from, p.to)?,
                PeriodWindow::Hours(h) => write!(f, "{h:?}")?,
                PeriodWindow::Path(path) => write!(f, "{path}")?,
            }
        }
        Ok(())
    }
}

fn hours_windows<E: de::Error>(s: &str) -> Result<Vec<PeriodWindow>, E> {
    if is_path(s.trim()) {
        return Ok(vec![PeriodWindow::Path(s.trim().to_string())]);
    }
    Ok(parse_hours(s)
        .map_err(E::custom)?
        .into_iter()
        .map(PeriodWindow::Hours)
        .collect())
}

/// A string with opening hours or a `from`/`to` mapping
struct PeriodItem(Vec<PeriodWindow>);

impl<'de> Deserialize<'de> for PeriodItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ItemVisitor;

        impl<'de> Visitor<'de> for ItemVisitor {
            type Value = PeriodItem;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "opening hours like mon-fri 6:30-21:00 or from and to")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                hours_windows(v).map(PeriodItem)
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let period = ExecutionPeriod::deserialize(MapAccessDeserializer::new(map))?;
                Ok(PeriodItem(vec![PeriodWindow::Instants(period)]))
            }
        }

        deserializer.deserialize_any(ItemVisitor)
    }
}

/// Accepts opening hours, one `from`/`to` mapping or a list of both, keeping
/// the parse error of a window instead of a generic "no variant matched"
impl<'de> Deserialize<'de> for PeriodEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PeriodVisitor;

        impl<'de> Visitor<'de> for PeriodVisitor {
            type Value = PeriodEvent;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(
                    f,
                    "opening hours, a period with from and to or a list of them"
                )
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                hours_windows(v).map(PeriodEvent)
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                ExecutionPeriod::deserialize(MapAccessDeserializer::new(map)).map(PeriodEvent::new)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut windows = Vec::new();
                while let Some(item) = seq.next_element::<PeriodItem>()? {
                    windows.extend(item.0);
                }
                if windows.is_empty() {
                    return Err(de::Error::custom("period list can not be empty"));
                }
                Ok(PeriodEvent(windows))
            }
        }

        deserializer.deserialize_any(PeriodVisitor)
    }
}

/// `from`/`to` are date and time expressions, days belong to the opening hours
/// string and would otherwise silently resolve to one fixed date
fn period_time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ExecuteTime, D::Error> {
    let time = str_to_time(deserializer)?;
    let (ExecuteTime::DateTime((_, supplied))
    | ExecuteTime::Date((_, supplied))
    | ExecuteTime::Time((_, supplied))) = &time;
    if has_day_list_prefix(supplied) {
        return Err(de::Error::custom(format!(
            "\"{supplied}\" has days, use the opening hours format for days, \
             for example period: mon-fri 6:30-21:00"
        )));
    }
    Ok(time)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ExecutionPeriod {
    #[serde(deserialize_with = "period_time")]
    pub from: ExecuteTime,
    #[serde(deserialize_with = "period_time")]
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

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    // 2026-12-14 is a Monday, 2026-12-19 a Saturday, 2026-12-20 a Sunday
    fn path_matches(yaml: &str, hours: Option<&str>, now: &str) -> bool {
        use crate::events::data::{Data, Metadata};

        let event: PeriodEvent = serde_yaml::from_str(yaml).unwrap();
        let data = match hours {
            Some(h) => Data::Json(serde_json::json!({ "hours": h })),
            None => Data::Json(serde_json::json!({})),
        };
        let (state, metadata) = (Default::default(), Metadata::default());
        event.is_within_period_with(
            dt(now),
            &ResolveContext {
                data: &data,
                args: &serde_json::Value::Null,
                state: &state,
                metadata: &metadata,
                segments: &[],
            },
        )
    }

    #[test]
    fn test_period_path_from_yaml() {
        let event: PeriodEvent = serde_yaml::from_str("data.hours").unwrap();
        assert!(matches!(&event.0[..], [PeriodWindow::Path(p)] if p == "data.hours"));
        // a literal string is still opening hours
        let event: PeriodEvent = serde_yaml::from_str("mon-fri").unwrap();
        assert!(matches!(&event.0[..], [PeriodWindow::Hours(_)]));
        // without a context a path never matches
        let event: PeriodEvent = serde_yaml::from_str("data.hours").unwrap();
        assert!(!event.is_within_period(dt("2026-12-14 07:00:00")));
    }

    #[test]
    fn test_period_path_resolves() {
        let hours = Some("mon-fri 6:30-21:00");
        assert!(path_matches("data.hours", hours, "2026-12-14 07:00:00"));
        assert!(!path_matches("data.hours", hours, "2026-12-14 22:00:00"));
        assert!(!path_matches("data.hours", hours, "2026-12-19 07:00:00"));
    }

    #[test]
    fn test_period_path_unresolved_or_unparseable_blocks() {
        assert!(!path_matches("data.hours", None, "2026-12-14 07:00:00"));
        assert!(!path_matches(
            "data.hours",
            Some("nonsense"),
            "2026-12-14 07:00:00"
        ));
    }

    #[test]
    fn test_period_list_mixes_path_and_literal() {
        let yaml = "- data.hours\n- sun 1:00-2:00";
        assert!(path_matches(
            yaml,
            Some("mon 9:00-10:00"),
            "2026-12-14 09:30:00"
        ));
        assert!(path_matches(yaml, None, "2026-12-20 01:30:00"));
        assert!(!path_matches(yaml, None, "2026-12-14 09:30:00"));
    }

    #[test]
    fn test_period_string_from_yaml() {
        let event: PeriodEvent =
            serde_yaml::from_str("mon-fri 6:30-21:00; sat 8:30-21:00").unwrap();
        for (now, expected) in [
            ("2026-12-14 07:00:00", true),
            ("2026-12-14 22:00:00", false),
            ("2026-12-19 09:00:00", true),
            ("2026-12-20 09:00:00", false),
        ] {
            assert_eq!(event.is_within_period(dt(now)), expected, "{now}");
        }
    }

    #[test]
    fn test_period_list_mixes_strings_and_mappings() {
        let event: PeriodEvent = serde_yaml::from_str(
            r#"
            - sun 1:00-2:00
            - from: 1 second ago
              to: in 1 second
            "#,
        )
        .unwrap();
        assert!(event.is_within_period(now()));
        assert!(event.is_within_period(dt("2026-12-20 01:30:00")));
    }

    #[test]
    fn test_period_string_errors_are_reported() {
        let error = serde_yaml::from_str::<PeriodEvent>("mon-fri 10:00-fri 20:00")
            .unwrap_err()
            .to_string();
        assert!(error.contains("a span needs a single day"), "{error}");
    }

    #[test]
    fn test_period_mapping_rejects_day_list() {
        for from in ["mon-fri 6:30", "weekdays 6:30"] {
            let error = serde_yaml::from_str::<PeriodEvent>(&format!("from: {from}\nto: 21:00"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("period: mon-fri"), "{from}: {error}");
        }
        // a single day keeps its meaning as a date and time
        serde_yaml::from_str::<PeriodEvent>("from: monday 10:00\nto: tomorrow").unwrap();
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
