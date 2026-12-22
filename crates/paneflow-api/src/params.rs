use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotAnObject(&'static str);

impl std::fmt::Display for NotAnObject {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "params must be an object of named fields, not {}",
            self.0
        )
    }
}

impl std::error::Error for NotAnObject {}

pub fn require_object(params: &mut Value) -> Result<(), NotAnObject> {
    let kind = match params {
        Value::Object(_) => return Ok(()),
        Value::Null => {
            *params = Value::Object(Map::new());
            return Ok(());
        }
        Value::Array(_) => "an array",
        Value::String(_) => "a string",
        Value::Number(_) => "a number",
        Value::Bool(_) => "a boolean",
    };
    Err(NotAnObject(kind))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_named_fields_or_nothing_are_params() {
        for (mut sent, read) in [
            (Value::Null, json!({})),
            (json!({}), json!({})),
            (json!({"session": "s"}), json!({"session": "s"})),
        ] {
            require_object(&mut sent).unwrap();
            assert_eq!(sent, read);
        }
        for mut sent in [json!([]), json!(["s"]), json!("s"), json!(1), json!(true)] {
            let before = sent.clone();
            let refused = require_object(&mut sent).unwrap_err().to_string();
            assert!(refused.starts_with("params must be an object"), "{refused}");
            assert_eq!(sent, before);
        }
    }
}
