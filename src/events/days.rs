use chrono::Weekday;
use human_date_parser::ParseError;
use serde::{Deserialize, Serialize};

/// Set of weekdays, one bit per day starting with Monday
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaySet(u8);

impl DaySet {
    pub const ALL: DaySet = DaySet(0b0111_1111);
    const WEEKDAYS: DaySet = DaySet(0b0001_1111);
    const WEEKEND: DaySet = DaySet(0b0110_0000);

    pub fn contains(self, day: Weekday) -> bool {
        self.0 & Self::bit(day) != 0
    }

    /// The day when the set holds exactly one
    pub fn single(self) -> Option<Weekday> {
        if self.0.count_ones() == 1 {
            Weekday::try_from(self.0.trailing_zeros() as u8).ok()
        } else {
            None
        }
    }

    fn bit(day: Weekday) -> u8 {
        1 << day.num_days_from_monday()
    }

    fn with(self, day: Weekday) -> Self {
        DaySet(self.0 | Self::bit(day))
    }

    /// Parses `weekdays`, `weekend`, `daily` or a list of days and ranges
    fn parse(token: &str) -> Result<Self, ParseError> {
        match token {
            "weekdays" => return Ok(Self::WEEKDAYS),
            "weekend" => return Ok(Self::WEEKEND),
            "daily" => return Ok(Self::ALL),
            _ => {}
        }

        let mut set = DaySet(0);
        for part in token.split(',') {
            match part.split_once('-') {
                Some((first, last)) => {
                    let (mut day, last) = (weekday(first)?, weekday(last)?);
                    set = set.with(day);
                    // a range may wrap around the end of the week (fri-mon)
                    while day != last {
                        day = day.succ();
                        set = set.with(day);
                    }
                }
                None => set = set.with(weekday(part)?),
            }
        }
        Ok(set)
    }
}

/// Parses a whole day token such as `mon-fri`, `weekend` or `sat`
pub fn parse_day_set(token: &str) -> Result<DaySet, ParseError> {
    DaySet::parse(&token.trim().to_lowercase())
}

/// True when the first word of `s` is a list of days (`mon-fri`, `sat,sun`,
/// `weekdays`), a lone day name (`monday`) is not a list
pub fn has_day_list_prefix(s: &str) -> bool {
    let first_word = s
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let first_segment = first_word.split([',', '-']).next().unwrap_or_default();
    matches!(first_word.as_str(), "weekdays" | "weekend" | "daily")
        || (first_word.contains([',', '-']) && weekday(first_segment).is_ok())
}

fn weekday(s: &str) -> Result<Weekday, ParseError> {
    s.parse().map_err(|_| ParseError::InvalidFormat)
}

/// Splits an optional weekday prefix (`mon-fri`, `mon,wed`, `weekend`, `sat`)
/// from a time expression
///
/// A first word only counts as a prefix when it starts with a day name or is a
/// keyword, so dates like `2024-01-05` are left alone. Once it looks like a
/// prefix any mistake in it is an error instead of a silent fallback.
pub fn split_day_prefix(s: &str) -> Result<Option<(DaySet, &str)>, ParseError> {
    let s = s.trim();
    let (token, rest) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
    let token_lower = token.to_lowercase();

    let first_segment = token_lower.split([',', '-']).next().unwrap_or_default();
    let is_prefix = matches!(token_lower.as_str(), "weekdays" | "weekend" | "daily")
        || weekday(first_segment).is_ok();
    if !is_prefix {
        return Ok(None);
    }

    let rest = rest.trim();
    if rest.is_empty() {
        // a lone day name (`monday`) is a plain date for the date parser
        let single_day = weekday(&token_lower).is_ok();
        return if single_day {
            Ok(None)
        } else {
            Err(ParseError::InvalidFormat)
        };
    }
    Ok(Some((DaySet::parse(&token_lower)?, rest)))
}

#[cfg(test)]
mod tests {
    use Weekday::*;

    use super::*;

    fn days(set: DaySet) -> Vec<Weekday> {
        [Mon, Tue, Wed, Thu, Fri, Sat, Sun]
            .into_iter()
            .filter(|d| set.contains(*d))
            .collect()
    }

    fn split(s: &str) -> (Vec<Weekday>, &str) {
        let (set, rest) = split_day_prefix(s).unwrap().unwrap();
        (days(set), rest)
    }

    #[test]
    fn test_single() {
        assert_eq!(parse_day_set("sat").unwrap().single(), Some(Sat));
        assert_eq!(parse_day_set("mon-fri").unwrap().single(), None);
    }

    #[test]
    fn test_parse_day_set() {
        assert!(parse_day_set("Mon,Wed").unwrap().contains(Wed));
        assert!(parse_day_set("weekend").unwrap().contains(Sun));
        assert_eq!(days(parse_day_set("daily").unwrap()).len(), 7);
        for s in ["mon-xyz", "10:00", ""] {
            assert!(parse_day_set(s).is_err(), "{s}");
        }
    }

    #[test]
    fn test_has_day_list_prefix() {
        for s in ["mon-fri 9:00", "weekdays", "sat,sun 8:00"] {
            assert!(has_day_list_prefix(s), "{s}");
        }
        for s in [
            "monday 10:00",
            "sat 11:00",
            "2024-01-05 10:00",
            "in 2 hours",
        ] {
            assert!(!has_day_list_prefix(s), "{s}");
        }
    }

    #[test]
    fn test_split_day_prefix_forms() {
        assert_eq!(
            split("mon-fri 10:00"),
            (vec![Mon, Tue, Wed, Thu, Fri], "10:00")
        );
        assert_eq!(split("Mon,Wed,fri 9:00"), (vec![Mon, Wed, Fri], "9:00"));
        assert_eq!(
            split("weekdays 8:00"),
            (vec![Mon, Tue, Wed, Thu, Fri], "8:00")
        );
        assert_eq!(split("weekend 8:00"), (vec![Sat, Sun], "8:00"));
        assert_eq!(split("daily 8:00").0.len(), 7);
        assert_eq!(split("sat 11:00"), (vec![Sat], "11:00"));
        assert_eq!(split("monday 11:00"), (vec![Mon], "11:00"));
        assert_eq!(split("fri-mon 7:00"), (vec![Mon, Fri, Sat, Sun], "7:00"));
        assert_eq!(
            split("weekdays   sunset"),
            (vec![Mon, Tue, Wed, Thu, Fri], "sunset")
        );
    }

    #[test]
    fn test_split_day_prefix_none() {
        for s in ["10:00", "in 2 hours", "2024-01-05 10:00", "tomorrow"] {
            assert!(split_day_prefix(s).unwrap().is_none(), "{s}");
        }
    }

    #[test]
    fn test_split_day_prefix_bare_single_day_is_not_a_prefix() {
        for s in ["monday", "Sat", "tue"] {
            assert!(split_day_prefix(s).unwrap().is_none(), "{s}");
        }
    }

    #[test]
    fn test_split_day_prefix_invalid() {
        for s in [
            "monday,tuesdya 10:00",
            "mon-xyz 10:00",
            "mon,,fri 10:00",
            "mon-fri",
        ] {
            assert!(split_day_prefix(s).is_err(), "{s}");
        }
    }
}
