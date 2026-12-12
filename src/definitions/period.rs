use anyhow::{anyhow, bail};

use crate::{
    events::{
        EventType, ReferencingEvent,
        days::has_day_list_prefix,
        period::{ExecutionPeriod, PeriodEvent},
        time::ExecuteTime,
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
        event_type: EventType::Period(PeriodEvent::new(ExecutionPeriod {
            from: period_time(&c, "from")?,
            to: period_time(&c, "to")?,
        })),
        ..Default::default()
    })
}

/// Days are not allowed in `from`/`to`, they belong to the opening hours format
fn period_time(c: &FieldCaptures, key: &str) -> Result<ExecuteTime, anyhow::Error> {
    let value: String = c.get_required_as(key)?;
    if has_day_list_prefix(&value) {
        bail!("{key} \"{value}\" has days, use period: mon-fri 6:30-21:00 for days");
    }
    value
        .parse()
        .map_err(|e| anyhow!("Unable to parse {key} \"{value}\": {e}"))
}

#[cfg(test)]
mod tests {
    use crate::{config::DefinitionConfig, gherkin::event_factory::EventFactory};

    use super::*;

    #[test]
    fn test_create_event_rejects_day_list() {
        let config: DefinitionConfig =
            serde_yaml::from_str(include_str!("definitions.yaml")).unwrap();
        let d = PeriodDefinition::from_config(config.get("period").unwrap()).unwrap();
        assert!(
            d.create_event(r#"between "mon-fri 9:00" and "22:00""#.to_string())
                .is_err()
        );
        assert!(
            d.create_event(r#"between "9:00" and "22:00""#.to_string())
                .unwrap()
                .is_some()
        );
    }
}
