use core::str::FromStr;
use std::fmt::Display;
use std::time::Duration;

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveDateTime, NaiveTime};
use human_date_parser::{ParseError, ParseResult, from_human_time};
use serde::{Deserialize, Serialize, de};

use crate::config::{location, now};
use crate::events::days::{DaySet, split_day_prefix};
use crate::sun_time::sunrise;
use crate::sun_time::sunset;

pub const COOL_DOWN_DURATION: Duration = Duration::from_millis(3000);
pub const EXECUTION_PERIOD: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TimeEvent {
    #[serde(deserialize_with = "str_to_time")]
    // hide time related string for insta
    #[cfg_attr(test, serde(serialize_with = "time_to_empty"))]
    pub execute_time: ExecuteTime,

    /// same event id can be used to overwrite a previous time event
    pub event_id: Option<String>,
}

impl TimeEvent {
    pub fn matches(&self, now: NaiveDateTime) -> bool {
        self.execute_time.within_execution_period(now)
    }

    pub fn expired(&self, now: NaiveDateTime) -> bool {
        match &self.execute_time {
            ExecuteTime::Time(_) => false,
            t => t.lt(now - EXECUTION_PERIOD),
        }
    }

    /// Gives the event a unique instance id unless one was set explicitly, so
    /// the same event can be scheduled many times without overwriting itself
    pub fn ensure_event_id(&mut self, name: &str) {
        if self.event_id.is_none() {
            let nanos = chrono::Utc::now()
                .timestamp_nanos_opt()
                .expect("timestamp in nanoseconds");
            self.event_id = Some(format!("{name}_{nanos}"));
        }
    }

    pub fn reset(mut self) -> Self {
        self.execute_time = self.execute_time.reset();
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecuteTime {
    // datetime and date can change depending on the supplied value
    DateTime((NaiveDateTime, String)),
    Date((NaiveDateTime, String)),
    Time((NaiveTime, String)),
}

impl ExecuteTime {
    pub fn gte(&self, now: NaiveDateTime) -> bool {
        match self {
            Self::DateTime((d, _)) => *d >= now,
            Self::Date((d, _)) => *d >= now,
            Self::Time((d, _)) => *d >= now.time(),
        }
    }

    pub fn lte(&self, now: NaiveDateTime) -> bool {
        match self {
            Self::DateTime((d, _)) => *d <= now,
            Self::Date((d, _)) => *d <= now,
            Self::Time((d, _)) => *d <= now.time(),
        }
    }

    pub fn within_execution_period(&self, now: NaiveDateTime) -> bool {
        match self {
            Self::DateTime((d, _)) => (now - *d)
                .abs()
                .to_std()
                .map(|s| s < EXECUTION_PERIOD)
                .unwrap_or_default(),
            Self::Date((d, _)) => (now - *d)
                .abs()
                .to_std()
                .map(|s| s < EXECUTION_PERIOD)
                .unwrap_or_default(),
            Self::Time((d, _)) => (now.time() - *d)
                .abs()
                .to_std()
                .map(|s| s < EXECUTION_PERIOD)
                .unwrap_or_default(),
        }
    }

    pub fn gt(&self, now: NaiveDateTime) -> bool {
        match self {
            Self::DateTime((d, _)) => *d > now,
            Self::Date((d, _)) => *d > now,
            Self::Time((d, _)) => *d > now.time(),
        }
    }

    pub fn lt(&self, now: NaiveDateTime) -> bool {
        match self {
            Self::DateTime((d, _)) => *d < now,
            Self::Date((d, _)) => *d < now,
            Self::Time((d, _)) => *d < now.time(),
        }
    }

    pub fn reset(self) -> Self {
        let supplied_str = match self {
            Self::DateTime((_, s)) => s,
            Self::Date((_, s)) => s,
            Self::Time((_, s)) => s,
        };

        supplied_str.parse().expect("time can not change")
    }
}

/// First instant on one of the `days` at the given time of day that is later
/// than `now` plus the execution period, so a repeat that just fired is not
/// scheduled for the same instant again
fn next_matching(now: NaiveDateTime, days: DaySet, time: NaiveTime) -> NaiveDateTime {
    next_matching_by(now, days, |date| date.and_time(time))
}

/// Same as `next_matching` for a time of day that depends on the date (sunrise)
fn next_matching_by(
    now: NaiveDateTime,
    days: DaySet,
    at: impl Fn(NaiveDate) -> NaiveDateTime,
) -> NaiveDateTime {
    let earliest = now + EXECUTION_PERIOD;
    (0..=7)
        .filter_map(|offset| now.date().checked_add_days(Days::new(offset)))
        .filter(|date| days.contains(date.weekday()))
        .map(at)
        .find(|instant| *instant > earliest)
        .expect("a day set always matches within a week")
}

/// Day lists (`mon-fri`, `weekdays`) are resolved to the next matching instant.
/// Single days (`monday 10:00`) are left to the date parser.
fn parse_day_list(s: &str) -> Result<Option<ExecuteTime>, ParseError> {
    let invalid_value = || ParseError::InvalidFormat;
    let Some((days, rest)) = split_day_prefix(s)? else {
        return Ok(None);
    };
    let first_word = s.split_whitespace().next().unwrap_or_default();
    let is_list = first_word.contains([',', '-'])
        || matches!(
            first_word.to_lowercase().as_str(),
            "weekdays" | "weekend" | "daily"
        );
    if !is_list {
        return Ok(None);
    }

    let now = now();
    let instant = match rest {
        "sunrise" | "sunset" => {
            let (lat, long) = location().ok_or_else(invalid_value)?;
            next_matching_by(now, days, |date| {
                let event = if rest == "sunrise" {
                    sunrise(lat, long, date)
                } else {
                    sunset(lat, long, date)
                };
                event.with_timezone(&Local).naive_local()
            })
        }
        _ => match from_human_time(rest, now)? {
            ParseResult::Time(time) => next_matching(now, days, time),
            _ => return Err(invalid_value()),
        },
    };
    Ok(Some(ExecuteTime::DateTime((instant, s.to_string()))))
}

impl FromStr for ExecuteTime {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid_value = || ParseError::InvalidFormat;
        if let Some(day_list) = parse_day_list(s)? {
            return Ok(day_list);
        }
        if s.contains("sunset") || s.contains("sunrise") {
            if let Some((lat, long)) = location() {
                return parse_sunrise_sunset(s, lat, long);
            } else {
                return Err(invalid_value());
            }
        }
        Ok(match from_human_time(s, now())? {
            ParseResult::Date(d) => {
                ExecuteTime::Date((NaiveDateTime::new(d, NaiveTime::default()), s.to_string()))
            }
            ParseResult::Time(d) => ExecuteTime::Time((d, s.to_string())),
            ParseResult::DateTime(d) => ExecuteTime::DateTime((d, s.to_string())),
        })
    }
}

fn parse_sunrise_sunset(s: &str, lat: f64, long: f64) -> Result<ExecuteTime, ParseError> {
    let invalid_value = || ParseError::InvalidFormat;
    let replace_sunset = s.starts_with("sunset");
    let replace_sunrise = s.starts_with("sunrise");

    let result = if replace_sunset {
        let sunset = s.replace("sunset", "");
        let s = if sunset.trim().is_empty() {
            "now"
        } else {
            sunset.trim()
        };
        from_human_time(s, now())
    } else if replace_sunrise {
        let sunrise = s.replace("sunrise", "");
        let s = if sunrise.trim().is_empty() {
            "now"
        } else {
            sunrise.trim()
        };
        from_human_time(s, now())
    } else {
        from_human_time(s, now())
    };

    Ok(match result? {
        ParseResult::Date(d) => {
            let dt = if s.contains("sunrise") {
                sunrise(lat, long, d)
            } else if s.contains("sunset") {
                sunset(lat, long, d)
            } else {
                return Err(invalid_value());
            };
            ExecuteTime::Date((dt.with_timezone(&Local).naive_local(), s.to_string()))
        }
        ParseResult::Time(_) => return Err(invalid_value()),
        ParseResult::DateTime(d) => {
            let calculate = |d: NaiveDateTime| {
                if replace_sunrise {
                    Ok(sunrise(lat, long, d.date()))
                } else if replace_sunset {
                    Ok(sunset(lat, long, d.date()))
                } else {
                    Err(invalid_value())
                }
            };

            let sun_dt: DateTime<Local> = calculate(d)?.into();
            let now = now();
            let time_diff = now.time() - d.time();

            // if its today an sunrise/sunset happened calculate next
            let dt = if sun_dt.date_naive() == now.date() && now >= sun_dt.naive_local() {
                calculate(
                    now.checked_add_days(Days::new(1))
                        .ok_or_else(invalid_value)?,
                )?
                .with_timezone(&Local)
                    - time_diff
            } else {
                sun_dt - time_diff
            };

            ExecuteTime::DateTime((dt.naive_local(), s.to_string()))
        }
    })
}

impl Display for ExecuteTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DateTime((d, _)) => write!(f, "{d}"),
            Self::Date((d, _)) => write!(f, "{d}"),
            Self::Time((d, _)) => write!(f, "{d}"),
        }
    }
}

pub fn str_to_time<'de, D>(deserializer: D) -> Result<ExecuteTime, D::Error>
where
    D: de::Deserializer<'de>,
{
    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum StringOrTime {
        String(String),
        Time(ExecuteTime),
    }
    let s: StringOrTime = de::Deserialize::deserialize(deserializer)?;
    match s {
        StringOrTime::String(s) => s.parse().map_err(de::Error::custom),
        StringOrTime::Time(t) => Ok(t),
    }
}

#[cfg(test)]
pub fn time_to_empty<S>(e: &ExecuteTime, s: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    if crate::config::INSTA_OUTPUT.get() {
        s.serialize_str("hidden")
    } else {
        e.serialize(s)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Datelike, Days, Duration, NaiveDate, Timelike};

    use crate::config::{init_location, now};

    use super::*;

    fn time_event(event_id: Option<&str>) -> TimeEvent {
        TimeEvent {
            execute_time: "now".parse().unwrap(),
            event_id: event_id.map(str::to_string),
        }
    }

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").unwrap()
    }

    #[test]
    fn test_next_matching() {
        let weekdays: DaySet = split_day_prefix("mon-fri 10:00").unwrap().unwrap().0;
        let ten = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
        // 2026-12-12 is a Saturday
        for (now, expected) in [
            ("2026-12-12 10:00:00", "2026-12-14 10:00:00"),
            ("2026-12-14 09:00:00", "2026-12-14 10:00:00"),
            // just fired, must not schedule the same instant again
            ("2026-12-14 10:00:00.2", "2026-12-15 10:00:00"),
            ("2026-12-18 10:30:00", "2026-12-21 10:00:00"),
        ] {
            assert_eq!(next_matching(dt(now), weekdays, ten), dt(expected), "{now}");
        }
    }

    #[test]
    fn test_parse_day_list_time() {
        let parsed: ExecuteTime = "mon-fri 10:00".parse().unwrap();
        let ExecuteTime::DateTime((at, supplied)) = parsed else {
            panic!("expected a datetime");
        };
        assert!(at.weekday().num_days_from_monday() < 5, "{at}");
        assert_eq!(at.time(), NaiveTime::from_hms_opt(10, 0, 0).unwrap());
        assert_eq!(supplied, "mon-fri 10:00");

        assert!("monday,tuesdya 10:00".parse::<ExecuteTime>().is_err());
        assert!("mon-fri in 2 hours".parse::<ExecuteTime>().is_err());
    }

    #[test]
    fn test_single_day_unchanged() {
        let parsed: ExecuteTime = "monday 10:00".parse().unwrap();
        let ExecuteTime::DateTime((at, _)) = parsed else {
            panic!("expected a datetime");
        };
        assert_eq!(at.weekday(), chrono::Weekday::Mon);
        assert_eq!(at.time(), NaiveTime::from_hms_opt(10, 0, 0).unwrap());
    }

    #[test]
    fn test_bare_day_name_unchanged() {
        for s in ["monday", "sat", "Sunday"] {
            let parsed: ExecuteTime = s.parse().unwrap_or_else(|e| panic!("{s}: {e:?}"));
            assert!(matches!(parsed, ExecuteTime::Date(_)), "{s}");
        }
    }

    #[test]
    fn test_day_list_reset() {
        let reset = "mon-fri 10:00".parse::<ExecuteTime>().unwrap().reset();
        let ExecuteTime::DateTime((at, _)) = reset else {
            panic!("expected a datetime");
        };
        assert!(at.weekday().num_days_from_monday() < 5, "{at}");
    }

    #[test]
    fn test_day_list_sunset() {
        init_location(52.37403, 4.88969);
        let parsed: ExecuteTime = "weekdays sunset".parse().unwrap();
        let ExecuteTime::DateTime((at, _)) = parsed else {
            panic!("expected a datetime");
        };
        assert!(at.weekday().num_days_from_monday() < 5, "{at}");
    }

    #[test]
    fn test_ensure_event_id_generates_unique_ids() {
        let mut first = time_event(None);
        let mut second = time_event(None);
        first.ensure_event_id("name");
        second.ensure_event_id("name");

        let (first, second) = (first.event_id.unwrap(), second.event_id.unwrap());
        assert!(first.starts_with("name_"), "{first}");
        assert!(second.starts_with("name_"), "{second}");
        assert_ne!(first, second);
    }

    #[test]
    fn test_ensure_event_id_keeps_explicit() {
        let mut event = time_event(Some("abc"));
        event.ensure_event_id("name");
        assert_eq!(event.event_id.as_deref(), Some("abc"));
    }

    #[test]
    fn test_execution_time_from_json() {
        let data = [
            ("now", now(), true),
            ("today", now().date().and_time(NaiveTime::default()), true),
            (
                "22:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(22, 0, 0).unwrap()),
                true,
            ),
            (
                "22:00:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_milli_opt(22, 0, 0, 999).unwrap()),
                true,
            ),
            (
                "22:00:01",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(22, 0, 0).unwrap()),
                false,
            ),
            (
                "22:00:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_milli_opt(21, 59, 59, 1).unwrap()),
                true,
            ),
            (
                "21:59:59",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(22, 0, 0).unwrap()),
                false,
            ),
        ];
        for (time, now, expected) in data {
            let time_event: TimeEvent =
                serde_json::from_str(&format!(r#"{{"execute_time":"{time}"}}"#)).unwrap();
            assert_eq!(
                time_event.matches(now),
                expected,
                "{time} {time_event:?} {now}"
            );
        }
    }

    #[test]
    fn test_execution_time_expired_from_json() {
        let data = [
            ("now", now(), false),
            ("yesterday 12:00", now(), true),
            ("today", now().date().and_time(NaiveTime::default()), false),
            (
                "yesterday",
                now().date().and_time(NaiveTime::default()),
                true,
            ),
            (
                "22:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(22, 0, 0).unwrap()),
                false,
            ),
            // time only events do not expire
            (
                "21:00",
                now()
                    .date()
                    .and_time(NaiveTime::from_hms_opt(22, 0, 0).unwrap()),
                false,
            ),
        ];
        for (time, now, expired) in data {
            let time_event: TimeEvent =
                serde_json::from_str(&format!(r#"{{"execute_time":"{time}"}}"#)).unwrap();
            assert_eq!(time_event.expired(now), expired, "{time} {time_event:?}");
        }
    }

    #[test]
    fn test_time_result_matches() {
        let now = now();
        let in_few_seconds = now + Duration::seconds(2);
        let time = ExecuteTime::Time((now.time(), now.time().to_string()));
        assert!(time.gte(now));
        assert!(time.within_execution_period(now));
        assert!(time.lt(in_few_seconds));
        assert!(!time.gte(in_few_seconds));
        assert!(!time.within_execution_period(in_few_seconds));
        assert!(!time.lt(now));

        let time = time.reset();
        //TODO milliseconds are not parsed
        assert!(!time.gte(now));
        assert!(time.within_execution_period(now));
        assert!(time.lt(in_few_seconds));
    }

    #[test]
    fn test_date_result_matches() {
        let now = now();
        let tomorrow = now
            .checked_add_days(Days::new(1))
            .unwrap()
            .date()
            .and_time(NaiveTime::from_hms_opt(0, 0, 0).unwrap());
        let time = ExecuteTime::Date((now, "tomorrow".to_string()));
        assert!(time.gte(now));
        assert!(time.within_execution_period(now));
        assert!(time.lt(now.checked_add_days(Days::new(1)).unwrap()));

        assert!(!time.gte(tomorrow));
        assert!(!time.within_execution_period(tomorrow));
        assert!(!time.lt(now));

        let time = time.reset();
        assert!(time.gte(tomorrow));
        assert!(time.within_execution_period(tomorrow));
        assert!(time.lt(tomorrow.checked_add_days(Days::new(1)).unwrap()));
    }

    #[test]
    fn test_date_time_result_matches() {
        let now = now();
        let tomorrow = now
            .checked_add_days(Days::new(1))
            .unwrap()
            .date()
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap());
        let time = ExecuteTime::DateTime((now, "tomorrow 12:00".to_string()));

        assert!(time.gte(now));
        assert!(time.within_execution_period(now));
        assert!(time.lt(now.checked_add_days(Days::new(1)).unwrap()));

        assert!(!time.gte(tomorrow));
        assert!(!time.within_execution_period(tomorrow));
        assert!(!time.lt(now));

        let time = time.reset();
        assert!(time.gte(tomorrow));
        assert!(time.within_execution_period(tomorrow));
        assert!(time.lt(tomorrow.checked_add_days(Days::new(1)).unwrap()));
    }

    // TODO test is using local time
    #[ignore]
    #[test]
    fn test_sunrise_from_str() {
        init_location(52.37403, 4.88969);
        let data = [
            (
                "2024-07-31 sunrise",
                NaiveDate::from_ymd_opt(2024, 7, 31)
                    .unwrap()
                    .and_hms_opt(6, 59, 36),
            ),
            (
                "2024-07-31 sunset",
                NaiveDate::from_ymd_opt(2024, 7, 31)
                    .unwrap()
                    .and_hms_opt(22, 33, 52),
            ),
            // disabled because now can not be changed in the library
            // (
            //     "sunset in 1 hour",
            //     NaiveDate::from_ymd_opt(2024, 7, 31)
            //         .unwrap()
            //         .and_hms_opt(3, 59, 37)
            //         .unwrap()
            //         .and_local_timezone(Local)
            //         .unwrap()
            //         .into(),
            // ),
            // (
            //     "sunset",
            //     NaiveDate::from_ymd_opt(2024, 7, 31)
            //         .unwrap()
            //         .and_hms_opt(19, 33, 51)
            //         .unwrap()
            //         .and_local_timezone(Local)
            //         .unwrap()
            //         .into(),
            // ),
            // (
            //     "sunset in 1 hours",
            //     NaiveDate::from_ymd_opt(2024, 7, 31)
            //         .unwrap()
            //         .and_hms_opt(20, 33, 51)
            //         .unwrap()
            //         .and_local_timezone(Local)
            //         .unwrap()
            //         .into(),
            // ),
            // (
            //     "sunrise 1 hours ago",
            //     NaiveDate::from_ymd_opt(2024, 7, 31)
            //         .unwrap()
            //         .and_hms_opt(2, 59, 37)
            //         .unwrap()
            //         .and_local_timezone(Local)
            //         .unwrap()
            //         .into(),
            // ),
        ];
        for (time, now) in data {
            let time_result = time.parse::<ExecuteTime>();
            if let Some(now) = now {
                let time_result = time_result.unwrap();
                assert!(
                    time_result.within_execution_period(now),
                    "{time} {time_result:?} {now}"
                );
            } else {
                assert!(time_result.is_err());
            }
        }
    }

    #[test]
    fn test_serialize_deserialize_time_event() {
        let now = now();
        let time = TimeEvent {
            execute_time: ExecuteTime::DateTime((now, "tomorrow 12:00".to_string())),
            event_id: None,
        };
        let s = serde_json::to_string(&time).unwrap();
        let result: TimeEvent = serde_json::from_str(&s).unwrap();
        assert!(result.matches(now));
    }

    #[test]
    #[ignore = "test weekday parsing"]
    fn test_relative_time() {
        let hour = now().hour();
        let data = [
            "monday".to_string(),
            "in 10s".to_string(),
            "wednesday 11:00".to_string(),
            "this wednesday 11:00".to_string(),
            "This week Monday 11:00".to_string(),
            "This week Sunday 11:00".to_string(),
            "This Sunday 11:00".to_string(),
            "Sunday 11:00".to_string(),
            "Next Sunday 11:00".to_string(),
            format!("{hour}:00"),
            "in 1 day".to_string(),
        ];
        for time in data {
            let time_event: TimeEvent =
                serde_json::from_str(&format!(r#"{{"execute_time":"{time}"}}"#)).unwrap();
            dbg!(&time_event);
        }
    }
}
