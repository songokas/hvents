use chrono::{Datelike, NaiveDateTime, NaiveTime, Timelike, Weekday};
use serde::{Deserialize, Serialize};

use crate::events::days::{DaySet, parse_day_set, split_day_prefix};

/// One window of an opening hours string such as `mon-fri 9:00-15:00`
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HoursWindow {
    /// Hours on each of the days, `None` is the whole day
    Daily {
        days: DaySet,
        hours: Option<(NaiveTime, NaiveTime)>,
    },
    /// One period from a weekday and time to another one, repeating weekly
    Span {
        from_day: Weekday,
        from: NaiveTime,
        to_day: Weekday,
        to: NaiveTime,
    },
}

impl HoursWindow {
    pub fn matches(&self, now: NaiveDateTime) -> bool {
        match self {
            Self::Daily { days, hours: None } => days.contains(now.weekday()),
            Self::Daily {
                days,
                hours: Some((from, to)),
            } => {
                let time = now.time();
                let today = days.contains(now.weekday());
                if from > to {
                    // crossing midnight, the early hours belong to the day it started on
                    let yesterday = now
                        .date()
                        .pred_opt()
                        .is_some_and(|d| days.contains(d.weekday()));
                    (today && time >= *from) || (yesterday && time < *to)
                } else {
                    today && time >= *from && time < *to
                }
            }
            Self::Span {
                from_day,
                from,
                to_day,
                to,
            } => {
                let position = |day: Weekday, time: NaiveTime| {
                    day.num_days_from_monday() * 86_400 + time.num_seconds_from_midnight()
                };
                let (start, end) = (position(*from_day, *from), position(*to_day, *to));
                let now = position(now.weekday(), now.time());
                if start <= end {
                    now >= start && now < end
                } else {
                    // wraps over the end of the week
                    now >= start || now < end
                }
            }
        }
    }
}

/// Parses windows separated by `;`, for example
/// `mon-fri 6:30-21:00; sat 8:30-21:00` or `mon 10:00-fri 20:00`
pub fn parse_hours(s: &str) -> Result<Vec<HoursWindow>, String> {
    let windows = s
        .split(';')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| parse_window(w).map_err(|e| format!("invalid period window \"{w}\": {e}")))
        .collect::<Result<Vec<_>, _>>()?;
    if windows.is_empty() {
        return Err(format!("period \"{s}\" has no windows"));
    }
    Ok(windows)
}

fn parse_window(w: &str) -> Result<HoursWindow, String> {
    if let Ok(days) = parse_day_set(w) {
        return Ok(HoursWindow::Daily { days, hours: None });
    }

    let (days, rest) = match split_day_prefix(w).map_err(|_| "unknown days")? {
        Some((days, rest)) => (Some(days), rest),
        None => (None, w),
    };
    let (first, second) = rest
        .split_once('-')
        .ok_or("expected hours like 9:00-15:00")?;
    let from = parse_time(first)?;

    let second = second.trim();
    if second.starts_with(|c: char| c.is_ascii_alphabetic()) {
        let from_day = days
            .and_then(DaySet::single)
            .ok_or("a span needs a single day before the first time")?;
        let (to_days, to_rest) = split_day_prefix(second)
            .map_err(|_| "unknown days")?
            .ok_or("expected a day before the second time")?;
        let to_day = to_days
            .single()
            .ok_or("a span needs a single day before the second time")?;
        let to = parse_time(to_rest)?;
        if (from_day, from) == (to_day, to) {
            return Err("start and end are the same".to_string());
        }
        return Ok(HoursWindow::Span {
            from_day,
            from,
            to_day,
            to,
        });
    }

    let to = parse_time(second)?;
    if from == to {
        return Err("start and end are the same".to_string());
    }
    Ok(HoursWindow::Daily {
        days: days.unwrap_or(DaySet::ALL),
        hours: Some((from, to)),
    })
}

fn parse_time(s: &str) -> Result<NaiveTime, String> {
    let s = s.trim();
    NaiveTime::parse_from_str(s, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M"))
        .map_err(|_| format!("\"{s}\" is not a clock time like 9:00"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    fn any_match(hours: &str, now: &str) -> bool {
        parse_hours(hours)
            .unwrap()
            .iter()
            .any(|w| w.matches(dt(now)))
    }

    // reference week: 2026-12-14 is a Monday, 12-19 a Saturday, 12-20 a Sunday

    #[test]
    fn test_parse_forms() {
        for (s, windows) in [
            ("mon-fri 9:00-15:00", 1),
            ("mon-fri", 1),
            ("9:00-15:00", 1),
            ("mon 10:00-fri 20:00", 1),
            ("mon 10:00 - fri 20:00", 1),
            ("mon-fri 6:30-21:00; sat 8:30-21:00", 2),
            ("mon-fri 6:30-21:00;", 1),
        ] {
            assert_eq!(parse_hours(s).unwrap().len(), windows, "{s}");
        }
    }

    #[test]
    fn test_parse_errors() {
        for s in [
            "",
            ";",
            "mon-fri 10:00-fri 20:00",
            "mon-fri 9:00-9:00",
            "mon 10:00-mon 10:00",
            "25:00-26:00",
            "mon-xyz 9:00-10:00",
            "9:00",
        ] {
            let error = parse_hours(s).unwrap_err();
            assert!(error.contains(s.trim_matches(';')), "{s}: {error}");
        }
    }

    #[test]
    fn test_matches_daily() {
        for (hours, now, expected) in [
            ("mon-fri 9:00-15:00", "2026-12-14 09:00:00", true),
            ("mon-fri 9:00-15:00", "2026-12-14 15:00:00", false),
            ("mon-fri 9:00-15:00", "2026-12-19 10:00:00", false),
            ("mon-fri", "2026-12-18 23:59:00", true),
            ("mon-fri", "2026-12-19 00:00:00", false),
            ("9:00-15:00", "2026-12-20 10:00:00", true),
        ] {
            assert_eq!(any_match(hours, now), expected, "{hours} {now}");
        }
    }

    #[test]
    fn test_matches_midnight_crossing() {
        for (hours, now, expected) in [
            ("fri 22:00-3:00", "2026-12-18 23:00:00", true),
            ("fri 22:00-3:00", "2026-12-19 01:00:00", true),
            ("fri 22:00-3:00", "2026-12-18 01:00:00", false),
            ("fri 22:00-3:00", "2026-12-19 23:00:00", false),
            ("sun 22:00-3:00", "2026-12-21 01:00:00", true),
        ] {
            assert_eq!(any_match(hours, now), expected, "{hours} {now}");
        }
    }

    #[test]
    fn test_matches_span() {
        for (hours, now, expected) in [
            ("mon 10:00-fri 20:00", "2026-12-14 09:59:00", false),
            ("mon 10:00-fri 20:00", "2026-12-14 10:00:00", true),
            ("mon 10:00-fri 20:00", "2026-12-16 03:00:00", true),
            ("mon 10:00-fri 20:00", "2026-12-18 19:59:00", true),
            ("mon 10:00-fri 20:00", "2026-12-18 20:00:00", false),
            ("mon 10:00-fri 20:00", "2026-12-19 12:00:00", false),
            ("fri 20:00-mon 8:00", "2026-12-19 12:00:00", true),
            ("fri 20:00-mon 8:00", "2026-12-21 07:59:00", true),
            ("fri 20:00-mon 8:00", "2026-12-21 08:00:00", false),
            ("fri 20:00-mon 8:00", "2026-12-23 12:00:00", false),
        ] {
            assert_eq!(any_match(hours, now), expected, "{hours} {now}");
        }
    }
}
