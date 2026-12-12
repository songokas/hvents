use crate::{
    events::{
        EventType, ReferencingEvent,
        period::{ExecutionPeriod, PeriodEvent},
    },
    gherkin::{
        expression_parser::FieldExpression,
        field_captures::FieldCaptures,
        macros::{impl_create_event, impl_from_config},
    },
};

pub struct PeriodDefinition {
    expressions: Vec<FieldExpression>,
}

impl_from_config!(PeriodDefinition);
impl_create_event!(PeriodDefinition);

fn create_event(c: FieldCaptures) -> Result<ReferencingEvent, anyhow::Error> {
    Ok(ReferencingEvent {
        event_type: EventType::Period(PeriodEvent::new(ExecutionPeriod::parse(
            &c.get_required_as::<String>("from")?,
            &c.get_required_as::<String>("to")?,
        )?)),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDateTime;

    use crate::{config::DefinitionConfig, gherkin::event_factory::EventFactory};

    use super::*;

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn test_create_event_with_days() {
        let config: DefinitionConfig =
            serde_yaml::from_str(include_str!("definitions.yaml")).unwrap();
        let d = PeriodDefinition::from_config(config.get("period").unwrap()).unwrap();
        let event = d
            .create_event(r#"between "mon-fri 9:00" and "22:00""#.to_string())
            .unwrap()
            .unwrap();
        let EventType::Period(period) = event.event_type else {
            panic!("expected a period event");
        };
        // 2026-12-14 is a Monday, 2026-12-19 a Saturday
        assert!(period.is_within_period(dt("2026-12-14 10:00:00")));
        assert!(!period.is_within_period(dt("2026-12-19 10:00:00")));
    }
}
