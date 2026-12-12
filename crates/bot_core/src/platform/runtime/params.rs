//! Declared strategy parameters: one list of specs gives validation, defaults
//! and the JSON schema shown by the API.

use std::collections::BTreeMap;
use std::fmt;

use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::{json, Map, Value};

/// A config problem, always naming the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: String,
    pub message: String,
}

impl FieldError {
    /// Error on `field`.
    #[must_use]
    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self { field: field.into(), message: message.into() }
    }
}

impl fmt::Display for FieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for FieldError {}

/// Type and inclusive range of a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamKind {
    Int { min: i64, max: i64 },
    /// Written as a string in YAML (`"0.05"`) to stay exact; plain numbers are
    /// accepted.
    Decimal { min: Decimal, max: Decimal },
    Bool,
    /// One of the listed values; an empty list accepts any text.
    Text { choices: &'static [&'static str] },
}

/// One declared parameter. `default: None` = required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamSpec {
    pub name: &'static str,
    pub kind: ParamKind,
    pub default: Option<Value>,
    pub description: &'static str,
}

impl ParamSpec {
    fn check(&self, value: &Value) -> Result<Value, String> {
        match &self.kind {
            ParamKind::Int { min, max } => match value.as_i64() {
                Some(v) if (*min..=*max).contains(&v) => Ok(json!(v)),
                Some(v) => Err(format!("{v} is outside {min}..={max}")),
                None => Err(format!("want an integer, got {value}")),
            },
            ParamKind::Decimal { min, max } => match as_decimal(value) {
                Some(v) if (*min..=*max).contains(&v) => Ok(json!(v.to_string())),
                Some(v) => Err(format!("{v} is outside {min}..={max}")),
                None => Err(format!("want a decimal, got {value}")),
            },
            ParamKind::Bool if value.is_boolean() => Ok(value.clone()),
            ParamKind::Bool => Err(format!("want true or false, got {value}")),
            ParamKind::Text { choices } => match value.as_str() {
                Some(v) if choices.is_empty() || choices.contains(&v) => Ok(value.clone()),
                Some(v) => Err(format!("{v:?} is not one of {choices:?}")),
                None => Err(format!("want text, got {value}")),
            },
        }
    }

    fn schema(&self) -> Value {
        let mut s = match &self.kind {
            ParamKind::Int { min, max } => json!({"type": "integer", "minimum": min, "maximum": max}),
            ParamKind::Decimal { min, max } => json!({
                "type": "string", "format": "decimal",
                "x-minimum": min.to_string(), "x-maximum": max.to_string(),
            }),
            ParamKind::Bool => json!({"type": "boolean"}),
            ParamKind::Text { choices: [] } => json!({"type": "string"}),
            ParamKind::Text { choices } => json!({"type": "string", "enum": choices}),
        };
        s["description"] = json!(self.description);
        if let Some(d) = &self.default {
            s["default"] = d.clone();
        }
        s
    }
}

fn as_decimal(value: &Value) -> Option<Decimal> {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    text.parse().or_else(|_| Decimal::from_scientific(&text)).ok()
}

/// JSON schema (draft 2020-12 subset) of a parameter list.
#[must_use]
pub fn json_schema(specs: &[ParamSpec]) -> Value {
    let properties: Map<String, Value> = specs.iter().map(|s| (s.name.to_owned(), s.schema())).collect();
    let required: Vec<&str> = specs.iter().filter(|s| s.default.is_none()).map(|s| s.name).collect();
    json!({"type": "object", "additionalProperties": false, "properties": properties, "required": required})
}

/// Validated parameters, defaults filled in.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Params(BTreeMap<String, Value>);

impl Params {
    /// Checks raw config values against the specs.
    ///
    /// # Errors
    /// Names the first unknown, missing or invalid field (`params.<name>`).
    pub fn validate(specs: &[ParamSpec], raw: &Map<String, Value>) -> Result<Self, FieldError> {
        let field = |name: &str| format!("params.{name}");
        if let Some(unknown) = raw.keys().find(|k| !specs.iter().any(|s| s.name == k.as_str())) {
            return Err(FieldError::new(field(unknown), "unknown parameter"));
        }
        let mut out = BTreeMap::new();
        for spec in specs {
            let value = raw
                .get(spec.name)
                .or(spec.default.as_ref())
                .ok_or_else(|| FieldError::new(field(spec.name), "required"))?;
            let checked = spec.check(value).map_err(|m| FieldError::new(field(spec.name), m))?;
            out.insert(spec.name.to_owned(), checked);
        }
        Ok(Self(out))
    }

    fn get<T>(&self, name: &str, want: &str, read: impl Fn(&Value) -> Option<T>) -> Result<T, FieldError> {
        self.0
            .get(name)
            .and_then(read)
            .ok_or_else(|| FieldError::new(format!("params.{name}"), format!("not declared as {want}")))
    }

    /// Integer parameter.
    ///
    /// # Errors
    /// The parameter is not declared as an integer.
    pub fn int(&self, name: &str) -> Result<i64, FieldError> {
        self.get(name, "an integer", Value::as_i64)
    }

    /// Decimal parameter.
    ///
    /// # Errors
    /// The parameter is not declared as a decimal.
    pub fn decimal(&self, name: &str) -> Result<Decimal, FieldError> {
        self.get(name, "a decimal", |v| v.as_str().and_then(|s| s.parse().ok()))
    }

    /// Boolean parameter.
    ///
    /// # Errors
    /// The parameter is not declared as a bool.
    pub fn bool(&self, name: &str) -> Result<bool, FieldError> {
        self.get(name, "a bool", Value::as_bool)
    }

    /// Text parameter.
    ///
    /// # Errors
    /// The parameter is not declared as text.
    pub fn text(&self, name: &str) -> Result<String, FieldError> {
        self.get(name, "text", |v| v.as_str().map(ToOwned::to_owned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn specs() -> Vec<ParamSpec> {
        let p = |name, kind, default| ParamSpec { name, kind, default, description: "d" };
        vec![
            p("levels", ParamKind::Int { min: 1, max: 50 }, None),
            p("spacing_bps", ParamKind::Decimal { min: dec!(1), max: dec!(500) }, Some(json!("10.5"))),
            p("log_scale", ParamKind::Bool, Some(json!(false))),
            p("mode", ParamKind::Text { choices: &["fade", "follow"] }, Some(json!("fade"))),
        ]
    }

    fn check(raw: &Value) -> Result<Params, FieldError> {
        Params::validate(&specs(), raw.as_object().unwrap())
    }

    #[test]
    fn should_fill_defaults_and_read_typed_values() {
        let p = check(&json!({"levels": 5})).unwrap();
        assert_eq!(p.int("levels"), Ok(5));
        assert_eq!(p.decimal("spacing_bps"), Ok(dec!(10.5)));
        assert_eq!(p.bool("log_scale"), Ok(false));
        assert_eq!(p.text("mode").unwrap(), "fade");
        assert_eq!(p.int("spacing_bps").unwrap_err().field, "params.spacing_bps");
    }

    #[test]
    fn should_accept_plain_numbers_for_decimals_without_float_noise() {
        let spacing = |v: Value| check(&json!({"levels": 5, "spacing_bps": v})).unwrap().decimal("spacing_bps");
        assert_eq!(spacing(json!(7.1)), Ok(dec!(7.1)));
        assert_eq!(spacing(json!(7)), Ok(dec!(7)));
    }

    #[test]
    fn should_name_the_bad_field() {
        for (raw, field) in [
            (json!({}), "params.levels"),
            (json!({"levels": 0}), "params.levels"),
            (json!({"levels": 51}), "params.levels"),
            (json!({"levels": "5"}), "params.levels"),
            (json!({"levels": 5, "spacing_bps": "0.99"}), "params.spacing_bps"),
            (json!({"levels": 5, "spacing_bps": "wide"}), "params.spacing_bps"),
            (json!({"levels": 5, "log_scale": "yes"}), "params.log_scale"),
            (json!({"levels": 5, "mode": "both"}), "params.mode"),
            (json!({"levels": 5, "spacing": "10"}), "params.spacing"),
        ] {
            let err = check(&raw).unwrap_err();
            assert_eq!(err.field, field, "{raw}");
            assert!(err.to_string().starts_with(field));
        }
    }

    #[test]
    fn should_describe_params_as_json_schema() {
        let s = json_schema(&specs());
        assert_eq!(s["required"], json!(["levels"]));
        assert_eq!(s["additionalProperties"], json!(false));
        assert_eq!(s["properties"]["levels"]["maximum"], json!(50));
        assert_eq!(s["properties"]["spacing_bps"]["default"], json!("10.5"));
        assert_eq!(s["properties"]["mode"]["enum"], json!(["fade", "follow"]));
    }
}
