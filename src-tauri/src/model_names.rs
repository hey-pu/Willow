use std::collections::BTreeMap;

pub type ModelDisplayNames = BTreeMap<String, BTreeMap<String, String>>;

const MAX_AGENT_BYTES: usize = 128;
const MAX_RAW_MODEL_BYTES: usize = 4096;
const MAX_DISPLAY_NAME_UTF16_UNITS: usize = 80;
const MAX_DISPLAY_NAMES_BYTES: usize = 48 * 1024;

pub fn normalize_display_name(value: &str) -> Result<Option<String>, String> {
    let normalized = value.trim();
    if normalized.is_empty() {
        return Ok(None);
    }
    if normalized.chars().any(|character| {
        character.is_control()
            || matches!(character, '\u{2028}' | '\u{2029}')
    }) {
        return Err("Model display names must fit on one line.".into());
    }
    if normalized.encode_utf16().count() > MAX_DISPLAY_NAME_UTF16_UNITS {
        return Err("Model display names must be 80 characters or fewer.".into());
    }
    Ok(Some(normalized.to_string()))
}

pub fn validate_display_names(names: &ModelDisplayNames) -> Result<(), String> {
    let mut total_bytes = 0;
    for (agent, models) in names {
        validate_identity(agent, "agent", MAX_AGENT_BYTES)?;
        total_bytes += agent.len();
        for (raw_model_id, display_name) in models {
            validate_identity(raw_model_id, "model ID", MAX_RAW_MODEL_BYTES)?;
            if normalize_display_name(display_name)?.is_none() {
                return Err("Saved model display names cannot be blank.".into());
            }
            total_bytes += raw_model_id.len() + display_name.len();
            if total_bytes > MAX_DISPLAY_NAMES_BYTES {
                return Err("Too many model display names are saved.".into());
            }
        }
    }
    let encoded = serde_json::to_vec(names).map_err(|error| error.to_string())?;
    if encoded.len() > MAX_DISPLAY_NAMES_BYTES {
        return Err("Model display names exceed the backup size limit.".into());
    }
    Ok(())
}

pub fn set_display_name(
    names: &mut ModelDisplayNames,
    agent: &str,
    raw_model_id: &str,
    value: &str,
) -> Result<Option<String>, String> {
    validate_identity(agent, "agent", MAX_AGENT_BYTES)?;
    validate_identity(raw_model_id, "model ID", MAX_RAW_MODEL_BYTES)?;
    let normalized = normalize_display_name(value)?;
    if let Some(display_name) = &normalized {
        names
            .entry(agent.to_string())
            .or_default()
            .insert(raw_model_id.to_string(), display_name.clone());
    } else if let Some(models) = names.get_mut(agent) {
        models.remove(raw_model_id);
        if models.is_empty() {
            names.remove(agent);
        }
    }
    validate_display_names(names)?;
    Ok(normalized)
}

pub fn get_display_name<'a>(
    names: &'a ModelDisplayNames,
    agent: &str,
    raw_model_id: &str,
) -> Option<&'a str> {
    names
        .get(agent)
        .and_then(|models| models.get(raw_model_id))
        .map(String::as_str)
}

fn validate_identity(value: &str, label: &str, maximum_bytes: usize) -> Result<(), String> {
    if value.trim().is_empty() || value.len() > maximum_bytes {
        return Err(format!("Invalid model {label}."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names_trim_clear_and_validate_single_line_unicode() {
        let mut names = ModelDisplayNames::new();
        assert_eq!(
            set_display_name(&mut names, "qoder", "raw-model", "  hungerG  ").unwrap(),
            Some("hungerG".into())
        );
        assert_eq!(get_display_name(&names, "qoder", "raw-model"), Some("hungerG"));
        assert_eq!(
            set_display_name(&mut names, "qoder", "raw-model", " \t ").unwrap(),
            None
        );
        assert!(names.is_empty());
        assert!(set_display_name(&mut names, "qoder", "raw-model", "line one\nline two").is_err());
        assert!(set_display_name(&mut names, "qoder", "raw-model", &"界".repeat(81)).is_err());
        assert_eq!(
            set_display_name(&mut names, "qoder", "raw-model", &"🪴".repeat(40)).unwrap(),
            Some("🪴".repeat(40))
        );
        assert!(set_display_name(&mut names, "qoder", "raw-model", "line\u{2028}break").is_err());
    }

    #[test]
    fn saved_mappings_reject_blank_values() {
        let names = BTreeMap::from([(
            "qoder".into(),
            BTreeMap::from([("raw-model".into(), " \n ".into())]),
        )]);
        assert!(validate_display_names(&names).is_err());
    }
}
