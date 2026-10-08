//! Formats kenari reads and writes whole but never edits in place: YAML and dotenv.

use serde_json::{Map, Value};

use crate::EditError;
use kenari_plan::Format;

pub(crate) fn parse_yaml(text: &str) -> Result<Value, EditError> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let v: Value = serde_yaml_ng::from_str(text).map_err(|e| EditError::Parse {
        format: Format::Yaml,
        message: e.to_string(),
    })?;
    // A file holding only comments parses as null: no settings.
    Ok(if v.is_null() {
        Value::Object(Map::new())
    } else {
        v
    })
}

pub(crate) fn render_yaml(value: &Value) -> Result<String, EditError> {
    serde_yaml_ng::to_string(value).map_err(|e| EditError::Parse {
        format: Format::Yaml,
        message: e.to_string(),
    })
}

pub(crate) fn parse_dotenv(text: &str) -> Result<Value, EditError> {
    crate::dotenv::parse_strict(text)
}

pub(crate) fn render_dotenv(value: &Value) -> Result<String, EditError> {
    crate::dotenv::render(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn yaml_roundtrips() {
        let v = json!({"a": {"b": [1, "two", null]}, "c": true});
        let text = render_yaml(&v).unwrap();
        assert_eq!(parse_yaml(&text).unwrap(), v);
        assert_eq!(parse_yaml("# only a comment\n").unwrap(), json!({}));
        assert!(parse_yaml("a: [1,").is_err());
    }
}
