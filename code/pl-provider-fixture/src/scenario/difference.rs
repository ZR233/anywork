//! First mismatch in an exact request. Values may contain credentials or user data,
//! so only report the JSON pointer and the expected/observed kinds.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldMismatch {
    pub pointer: String,
    pub expected: String,
    pub actual: String,
}

impl FieldMismatch {
    pub(super) fn first(expected: &Value, actual: &Value) -> Option<Self> {
        if expected == actual {
            return None;
        }
        let mut pointer = String::new();
        let (mut left, mut right) = (Some(expected), Some(actual));
        loop {
            match (left, right) {
                (Some(Value::Array(a)), Some(Value::Array(b))) => {
                    let index = a.iter().zip(b).take_while(|(x, y)| x == y).count();
                    pointer.push_str(&format!("/{index}"));
                    left = a.get(index);
                    right = b.get(index);
                }
                (Some(Value::Object(a)), Some(Value::Object(b))) => {
                    let key = a.keys().chain(b.keys()).find(|k| a.get(*k) != b.get(*k))?;
                    pointer.push('/');
                    pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
                    left = a.get(key);
                    right = b.get(key);
                }
                _ => break,
            }
        }
        Some(Self {
            pointer,
            expected: kind(left).into(),
            actual: kind(right).into(),
        })
    }
}

fn kind(value: Option<&Value>) -> &'static str {
    match value {
        None => "missing",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}
