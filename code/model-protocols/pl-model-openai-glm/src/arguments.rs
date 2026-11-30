//! Corrections for observed GLM Responses argument encodings.

pub(super) fn normalize(name: &str, arguments: &str) -> Option<String> {
    match name {
        "discover_tools" => normalize_discovery_selection(arguments),
        "wait" => normalize_wait(arguments),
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

fn normalize_wait(arguments: &str) -> Option<String> {
    if serde_json::from_str::<serde_json::Value>(arguments).is_ok() {
        return None;
    }
    let bytes = arguments.as_bytes();
    let mut cursor = 0;
    let mut depth = 0_u32;
    let mut start = 0;
    let mut repaired = String::new();
    while let Some(&byte) = bytes.get(cursor) {
        match byte {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth = depth.checked_sub(1)?,
            b'"' => {
                let key_start = cursor;
                cursor = string_end(bytes, cursor + 1)?;
                let key = &arguments[key_start..=cursor];
                if depth == 1
                    && matches!(key, "\"kind\"" | "\"mode\"")
                    && let Some(after_colon) =
                        arguments[cursor + 1..].trim_start().strip_prefix(':')
                {
                    let value = after_colon.trim_start();
                    let length = value.bytes().take_while(u8::is_ascii_alphabetic).count();
                    let (word, suffix) = value.split_at(length);
                    if matches!(
                        (key, word),
                        ("\"kind\"", "task") | ("\"mode\"", "all" | "any")
                    ) && suffix.trim_start().starts_with([',', '}'])
                    {
                        let position = arguments.len() - value.len();
                        repaired.push_str(&arguments[start..position]);
                        repaired.push('"');
                        repaired.push_str(word);
                        repaired.push('"');
                        start = position + word.len();
                        cursor = start;
                        continue;
                    }
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    if start == 0 {
        return None;
    }
    repaired.push_str(&arguments[start..]);
    serde_json::from_str::<serde_json::Value>(&repaired).ok()?;
    Some(repaired)
}

fn string_end(bytes: &[u8], mut index: usize) -> Option<usize> {
    while let Some(byte) = bytes.get(index) {
        match byte {
            b'"' => return Some(index),
            b'\\' => index += 1,
            _ => {}
        }
        index += 1;
    }
    None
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

    #[test]
    fn quotes_only_the_confirmed_wait_enum_values() {
        let received = r#"{"kind":task,"mode":all,"refs":[{"callIndex": 0}, {"callIndex": 1}],"timeoutMs":115000}"#;
        let fixed = r#"{"kind":"task","mode":"all","refs":[{"callIndex": 0}, {"callIndex": 1}],"timeoutMs":115000}"#;
        assert_eq!(normalize("wait", received).as_deref(), Some(fixed));
        assert_eq!(normalize("exec", received), None);
        assert_eq!(normalize("wait", fixed), None);
        assert_eq!(normalize("wait", r#"{"kind":madeUp,"mode":all}"#), None);
        assert_eq!(
            normalize("wait", r#"{"kind":task,"value":{"mode":all}}"#),
            None
        );
        assert_eq!(
            normalize("wait", r#"{"kind":"task","mode":all,"refs":[invalid]}"#),
            None
        );
    }
}
