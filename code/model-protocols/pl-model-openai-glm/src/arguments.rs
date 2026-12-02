//! Corrections for observed GLM Responses argument encodings.

pub(super) fn normalize(name: &str, arguments: &str) -> Option<String> {
    match name {
        "discover_tools" => normalize_discovery_selection(arguments),
        _ => None,
    }
}

fn normalize_discovery_selection(arguments: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct StringifiedSelection {
        ids: String,
    }

    let selection: StringifiedSelection = serde_json::from_str(arguments).ok()?;
    let ids: Vec<String> = serde_json::from_str(&selection.ids).ok()?;
    Some(serde_json::json!({ "ids": ids }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_only_the_stringified_discovery_selection_array() {
        let received = r#"{"ids":"[\"show_files\", \"view_image\"]"}"#;
        assert_eq!(
            normalize("discover_tools", received).as_deref(),
            Some(r#"{"ids":["show_files","view_image"]}"#)
        );
        assert_eq!(normalize("exec", received), None);
        for unchanged in [
            r#"{"query":"image"}"#,
            r#"{"ids":["show_files"]}"#,
            r#"{"ids":"show_files"}"#,
            r#"{"ids":"[123]"}"#,
            r#"{"query":"image","ids":"[\"show_files\"]"}"#,
            r#"{"ids":"[\"show_files\"]","ids":"[\"view_image\"]"}"#,
        ] {
            assert_eq!(normalize("discover_tools", unchanged), None, "{unchanged}");
        }
    }
}
