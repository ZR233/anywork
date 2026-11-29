//! Corrections for provider Responses frames that encode known wait enum values as bare words.

pub(super) fn normalize_wait(name: &str, arguments: &str) -> Option<String> {
    if name != "wait" || serde_json::from_str::<serde_json::Value>(arguments).is_ok() {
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
    fn quotes_only_the_confirmed_wait_enum_values() {
        let received = r#"{"kind":task,"mode":all,"refs":[{"callIndex": 0}, {"callIndex": 1}],"timeoutMs":115000}"#;
        let fixed = r#"{"kind":"task","mode":"all","refs":[{"callIndex": 0}, {"callIndex": 1}],"timeoutMs":115000}"#;
        assert_eq!(normalize_wait("wait", received).as_deref(), Some(fixed));
        assert_eq!(normalize_wait("exec", received), None);
        assert_eq!(normalize_wait("wait", fixed), None);
        assert_eq!(
            normalize_wait("wait", r#"{"kind":madeUp,"mode":all}"#),
            None
        );
        assert_eq!(
            normalize_wait("wait", r#"{"kind":task,"value":{"mode":all}}"#),
            None
        );
        assert_eq!(
            normalize_wait("wait", r#"{"kind":"task","mode":all,"refs":[invalid]}"#),
            None
        );
    }
}
