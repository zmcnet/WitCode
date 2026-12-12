//! Minimal, fail-closed JSON Schema subset for capability contracts.
//!
//! P15 deliberately avoids a new dependency. The supported keywords are:
//! `type`, `required`, `properties`, `additionalProperties`, `items`, `enum`,
//! `minimum`, `maximum`, `minLength`, `maxLength`, plus informational `title`
//! and `description`. [`validate_definition`] rejects any other keyword so a
//! backend cannot ship a schema whose constraints silently do not run.
//!
//! Validation does not mutate or coerce values.

use serde_json::{Map, Value};

const ALLOWED_KEYWORDS: &[&str] = &[
    "type",
    "required",
    "properties",
    "additionalProperties",
    "items",
    "enum",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "title",
    "description",
];

const SIMPLE_TYPES: &[&str] = &[
    "object", "array", "string", "number", "integer", "boolean", "null",
];

/// Validates `value` against `schema`; returns every diagnostic on failure.
///
/// # Errors
///
/// A non-empty diagnostic list when the schema or the value is not supported.
pub fn validate(schema: &Value, value: &Value) -> Result<(), Vec<String>> {
    let mut diagnostics = Vec::new();
    validate_value(schema, value, "$", &mut diagnostics);
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

/// Checks that a capability schema only uses supported keywords.
///
/// # Errors
///
/// Returns every structural problem found in the schema.
pub fn validate_definition(schema: &Value) -> Result<(), Vec<String>> {
    let mut diagnostics = Vec::new();
    check_schema(schema, "$", &mut diagnostics);
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

fn check_schema(schema: &Value, path: &str, diagnostics: &mut Vec<String>) {
    let Some(object) = schema.as_object() else {
        if !schema.is_boolean() {
            diagnostics.push(format!("{path}: schema must be an object or boolean"));
        }
        return;
    };

    for key in object.keys() {
        if !ALLOWED_KEYWORDS.contains(&key.as_str()) {
            diagnostics.push(format!("{path}: unsupported schema keyword {key:?}"));
        }
    }

    if let Some(expected) = object.get("type") {
        check_type(expected, path, diagnostics);
    }

    if let Some(required) = object.get("required") {
        match required {
            Value::Array(items) => {
                for item in items {
                    if item.as_str().is_none() {
                        diagnostics.push(format!("{path}.required: entries must be strings"));
                    }
                }
            }
            _ => diagnostics.push(format!("{path}.required: must be an array")),
        }
    }

    if let Some(properties) = object.get("properties") {
        match properties.as_object() {
            Some(properties) => {
                for (key, child) in properties {
                    check_schema(child, &format!("{path}.properties.{key}"), diagnostics);
                }
            }
            None => diagnostics.push(format!("{path}.properties: must be an object")),
        }
    }

    if let Some(additional) = object.get("additionalProperties") {
        if !additional.is_boolean() {
            check_schema(
                additional,
                &format!("{path}.additionalProperties"),
                diagnostics,
            );
        }
    }

    if let Some(items) = object.get("items") {
        check_schema(items, &format!("{path}.items"), diagnostics);
    }

    if let Some(enum_values) = object.get("enum") {
        match enum_values {
            Value::Array(items) if !items.is_empty() => {}
            _ => diagnostics.push(format!("{path}.enum: must be a non-empty array")),
        }
    }

    for key in ["minimum", "maximum"] {
        if let Some(value) = object.get(key) {
            if value.as_f64().is_none() {
                diagnostics.push(format!("{path}.{key}: must be a number"));
            }
        }
    }

    for key in ["minLength", "maxLength"] {
        if let Some(value) = object.get(key) {
            if value.as_u64().is_none() {
                diagnostics.push(format!("{path}.{key}: must be a non-negative integer"));
            }
        }
    }
}

fn check_type(expected: &Value, path: &str, diagnostics: &mut Vec<String>) {
    match expected {
        Value::String(name) => {
            if !SIMPLE_TYPES.contains(&name.as_str()) {
                diagnostics.push(format!("{path}.type: unsupported type {name:?}"));
            }
        }
        Value::Array(names) => {
            if names.is_empty() {
                diagnostics.push(format!("{path}.type: type array must not be empty"));
            }
            for name in names {
                match name.as_str() {
                    Some(name) if SIMPLE_TYPES.contains(&name) => {}
                    Some(name) => {
                        diagnostics.push(format!("{path}.type: unsupported type {name:?}"));
                    }
                    None => diagnostics.push(format!("{path}.type: entries must be strings")),
                }
            }
        }
        _ => diagnostics.push(format!("{path}.type: must be a string or array of strings")),
    }
}

fn validate_value(schema: &Value, value: &Value, path: &str, diagnostics: &mut Vec<String>) {
    match schema {
        Value::Bool(true) => {}
        Value::Bool(false) => {
            diagnostics.push(format!("{path}: schema forbids any value"));
        }
        Value::Object(object) => validate_object(object, value, path, diagnostics),
        _ => {
            diagnostics.push(format!("{path}: schema is neither an object nor a boolean"));
        }
    }
}

fn validate_object(
    schema: &Map<String, Value>,
    value: &Value,
    path: &str,
    diagnostics: &mut Vec<String>,
) {
    if let Some(expected) = schema.get("type") {
        if !matches_type(expected, value) {
            diagnostics.push(format!(
                "{path}: expected {}, got {}",
                describe_type(expected),
                value_type(value)
            ));
            return;
        }
    }

    if let Some(enum_values) = schema.get("enum").and_then(Value::as_array) {
        if !enum_values.iter().any(|candidate| candidate == value) {
            diagnostics.push(format!("{path}: value is not in the declared enum"));
        }
    }

    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        if let Some(map) = value.as_object() {
            for key in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(key) {
                    diagnostics.push(format!("{path}: missing required property {key:?}"));
                }
            }
        }
    }

    if let Some(map) = value.as_object() {
        let properties = schema.get("properties").and_then(Value::as_object);
        if let Some(properties) = properties {
            for (key, child) in properties {
                if let Some(field) = map.get(key) {
                    validate_value(child, field, &format!("{path}.{key}"), diagnostics);
                }
            }
        }

        match schema.get("additionalProperties") {
            Some(Value::Bool(false)) => {
                for key in map.keys() {
                    if !properties.is_some_and(|properties| properties.contains_key(key)) {
                        diagnostics.push(format!(
                            "{path}: unexpected property {key:?} (additionalProperties=false)"
                        ));
                    }
                }
            }
            Some(additional) if additional.is_object() => {
                for (key, field) in map {
                    if !properties.is_some_and(|properties| properties.contains_key(key)) {
                        validate_value(additional, field, &format!("{path}.{key}"), diagnostics);
                    }
                }
            }
            _ => {}
        }
    }

    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (index, item) in array.iter().enumerate() {
            validate_value(items, item, &format!("{path}[{index}]"), diagnostics);
        }
    }

    if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64) {
        if let Some(number) = value.as_f64() {
            if number < minimum {
                diagnostics.push(format!("{path}: {number} is below minimum {minimum}"));
            }
        }
    }

    if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64) {
        if let Some(number) = value.as_f64() {
            if number > maximum {
                diagnostics.push(format!("{path}: {number} is above maximum {maximum}"));
            }
        }
    }

    if let Some(text) = value.as_str() {
        let length = text.chars().count() as u64;
        if let Some(minimum) = schema.get("minLength").and_then(Value::as_u64) {
            if length < minimum {
                diagnostics.push(format!(
                    "{path}: length {length} is below minLength {minimum}"
                ));
            }
        }
        if let Some(maximum) = schema.get("maxLength").and_then(Value::as_u64) {
            if length > maximum {
                diagnostics.push(format!(
                    "{path}: length {length} is above maxLength {maximum}"
                ));
            }
        }
    }
}

fn matches_type(expected: &Value, value: &Value) -> bool {
    match expected {
        Value::String(name) => type_matches(name, value),
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .any(|name| type_matches(name, value)),
        _ => false,
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => {
            value.as_i64().is_some()
                || value.as_u64().is_some()
                || value.as_f64().is_some_and(|number| number.fract() == 0.0)
        }
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn describe_type(expected: &Value) -> String {
    match expected {
        Value::String(name) => name.clone(),
        Value::Array(names) => names
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" | "),
        _ => "unknown type".to_owned(),
    }
}

fn value_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_matching_objects() {
        let schema = json!({
            "type": "object",
            "required": ["sessionId"],
            "properties": {
                "sessionId": { "type": "string", "minLength": 1 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 10 }
            },
            "additionalProperties": false
        });
        assert!(validate(&schema, &json!({"sessionId": "s1", "limit": 3})).is_ok());
        assert!(validate_definition(&schema).is_ok());
    }

    #[test]
    fn rejects_missing_extra_wrong_type_and_bounds() {
        let schema = json!({
            "type": "object",
            "required": ["sessionId"],
            "properties": {
                "sessionId": { "type": "string" },
                "limit": { "type": "integer", "maximum": 10 }
            },
            "additionalProperties": false
        });

        let missing = validate(&schema, &json!({"limit": 2})).expect_err("missing");
        assert!(missing.iter().any(|line| line.contains("sessionId")));

        let extra = validate(&schema, &json!({"sessionId": "s", "other": 1})).expect_err("extra");
        assert!(extra.iter().any(|line| line.contains("other")));

        let wrong = validate(&schema, &json!({"sessionId": 4})).expect_err("type");
        assert!(wrong.iter().any(|line| line.contains("expected string")));

        let bound = validate(&schema, &json!({"sessionId": "s", "limit": 11})).expect_err("max");
        assert!(bound.iter().any(|line| line.contains("maximum")));
    }

    #[test]
    fn supports_arrays_unions_and_enums() {
        let schema = json!({
            "type": "object",
            "properties": {
                "mode": { "enum": ["a", "b"] },
                "values": { "type": "array", "items": { "type": "number" } },
                "maybe": { "type": ["string", "null"] }
            }
        });
        assert!(validate(
            &schema,
            &json!({"mode": "a", "values": [1, 2.5], "maybe": null})
        )
        .is_ok());
        assert!(validate(&schema, &json!({"mode": "c"})).is_err());
        assert!(validate(&schema, &json!({"values": ["x"]})).is_err());
    }

    #[test]
    fn rejects_unsupported_keywords_fail_closed() {
        let schema = json!({ "type": "object", "patternProperties": {} });
        let diagnostics = validate_definition(&schema).expect_err("unsupported");
        assert!(diagnostics
            .iter()
            .any(|line| line.contains("patternProperties")));
    }
}
