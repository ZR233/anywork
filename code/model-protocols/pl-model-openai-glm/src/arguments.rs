//! GLM Responses can encode a JSON array of strings as one JSON string.
use serde::{Deserialize, Deserializer, de};
use serde_json::{Value, value::RawValue};
use std::collections::BTreeMap;

pub(super) fn normalize(schema: &Value, arguments: &str) -> Option<String> {
    let properties = schema.get("properties")?.as_object()?;
    let mut arguments = serde_json::from_str::<Arguments>(arguments).ok()?.0;
    let mut changed = false;
    for (key, value) in &mut arguments {
        let Some(property) = properties.get(key) else {
            continue;
        };
        if property["type"] != "array" || property["items"]["type"] != "string" {
            continue;
        }
        if let Ok(text) = serde_json::from_str::<String>(value.get())
            && let Ok(items) = serde_json::from_str::<Vec<String>>(&text)
        {
            *value = serde_json::value::to_raw_value(&items).ok()?;
            changed = true;
        }
    }
    changed.then(|| serde_json::to_string(&arguments).expect("validated JSON arguments"))
}

/// Keep unmodified values as raw JSON and reject ambiguous duplicate argument names.
struct Arguments(BTreeMap<String, Box<RawValue>>);

impl<'de> Deserialize<'de> for Arguments {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ArgumentMap;

        impl<'de> de::Visitor<'de> for ArgumentMap {
            type Value = Arguments;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON object containing distinct argument names")
            }

            fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut fields = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, Box<RawValue>>()? {
                    if fields.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate tool argument name"));
                    }
                }
                Ok(Arguments(fields))
            }
        }

        deserializer.deserialize_map(ArgumentMap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_normalizes_string_arrays_typed_by_the_frozen_schema() {
        let schema = json!({"properties":{
            "targets":{"type":"array","items":{"type":"string"}},
            "text":{"type":"string"},
            "ambiguous":{"type":["array","string"],"items":{"type":"string"}},
            "unconstrained":{"type":"array"}
        }});
        let received =
            r#"{"targets":"[\"one\", \"two\"]","text":"[]","ambiguous":"[]","unconstrained":"[]"}"#;
        let normalized: Value =
            serde_json::from_str(&normalize(&schema, received).unwrap()).unwrap();
        assert_eq!(
            normalized,
            json!({
                "targets":["one","two"],"text":"[]","ambiguous":"[]","unconstrained":"[]"
            })
        );
        for unchanged in [
            r#"{"targets":["already typed"]}"#,
            r#"{"targets":"[123]"}"#,
            r#"{"targets":"[]","targets":"[]"}"#,
            r#"{"unknown":"[]"}"#,
        ] {
            assert_eq!(normalize(&schema, unchanged), None, "{unchanged}");
        }
    }
}
