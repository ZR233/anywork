//! Request-local diagnostic redaction, shared only with that attempt's bounded writer.
use super::{HeaderMap, PureError};
use std::sync::OnceLock;

#[derive(Clone)]
pub struct RequestDiagnostics {
    secrets: Vec<String>,
    response_secrets: OnceLock<Vec<String>>,
}

impl RequestDiagnostics {
    pub fn from_headers(headers: &HeaderMap) -> Self {
        Self {
            secrets: Self::secrets(headers),
            response_secrets: OnceLock::new(),
        }
    }

    pub(super) fn response_headers(&self, headers: &HeaderMap) {
        self.response_secrets.get_or_init(|| Self::secrets(headers));
    }

    fn secrets(headers: &HeaderMap) -> Vec<String> {
        let mut secrets = Vec::new();
        for (name, value) in headers {
            let name = name.as_str();
            let cookie = matches!(name, "cookie" | "set-cookie");
            if !value.is_sensitive()
                && !cookie
                && !matches!(
                    name,
                    "authorization"
                        | "proxy-authorization"
                        | "api-key"
                        | "x-api-key"
                        | "x-goog-api-key"
                        | "x-auth-token"
                        | "x-access-token"
                )
            {
                continue;
            }
            if let Ok(value) = std::str::from_utf8(value.as_bytes()) {
                if cookie {
                    for pair in value.split(';') {
                        if let Some((_, val)) = pair.split_once('=')
                            && !val.trim().trim_matches('"').is_empty()
                        {
                            secrets.push(val.trim().trim_matches('"').to_owned());
                        }
                        if name == "set-cookie" {
                            break;
                        }
                    }
                    continue;
                }
                if !value.is_empty() {
                    secrets.push(value.to_owned());
                }
                // Retain the credential independently of the Authorization scheme: a provider
                // may reflect only the bearer itself, not the complete sensitive header.
                if let Some((_, credential)) = value.split_once(' ')
                    && !credential.is_empty()
                {
                    secrets.push(credential.to_owned());
                }
            }
        }
        secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
        secrets.dedup();
        secrets
    }

    fn credentials(&self) -> impl Iterator<Item = &String> {
        self.secrets
            .iter()
            .chain(self.response_secrets.get().into_iter().flatten())
    }

    pub fn redact_text(&self, input: &str) -> String {
        let mut text = input.to_owned();
        self.text(&mut text);
        text
    }

    /// Keep normal provider redaction markers on identifiers. Do not collect
    /// free-form text, encoded data or credentials as correlation fields.
    pub fn safe_identifier(&self, value: &str) -> Option<String> {
        if value.is_empty()
            || value.len() > 256
            || value.contains(['\\', '"'])
            || value.chars().any(char::is_control)
        {
            return None;
        }
        let id = self.redact_text(value);
        (id.len() <= 256 && !suspicious(&id)).then_some(id)
    }

    pub fn text(&self, text: &mut String) {
        for secret in self.credentials() {
            // A short cookie value must not recursively amplify earlier markers.
            let marker = "[REDACTED_CREDENTIAL]";
            *text = text.replace(secret, if marker.contains(secret) { "*" } else { marker });
        }
        *text = super::super::provider_error::redact_secret_like_values(text);
    }

    /// Redact unambiguous matches in place; suppress the field when a credential
    /// spans encodings or fragments and cannot be safely cut out of the original.
    pub fn capture_text(&self, mut text: String, incomplete: bool) -> Option<String> {
        for secret in self.credentials() {
            if text.contains(secret) {
                text = text.replace(secret, &"*".repeat(secret.len()));
            }
        }
        // Never serialize the projection. Bound both nesting and total work,
        // including repeated decoding of large, nested tool arguments.
        let mut budget = 160 * 1024 * 1024;
        self.inspect_layer(&text, incomplete, 0, &mut budget)?;
        Some(text)
    }

    fn inspect_layer(
        &self,
        text: &str,
        incomplete: bool,
        depth: usize,
        budget: &mut usize,
    ) -> Option<()> {
        *budget = budget.checked_sub(text.len())?;
        let projected = text.contains("%20").then(|| text.replace("%20", " "));
        let text = projected.as_deref().unwrap_or(text);
        if suspicious(text) {
            return None;
        }
        let mut overlap = 128_usize;
        for secret in self.credentials() {
            if text.contains(secret) || (incomplete && cut_credential(text, secret, depth == 0)) {
                return None;
            }
            // An error body can also contain an escaped credential outside
            // a full JSON string (for example, a literal backslash and `t`).
            if text.contains('\\')
                && secret
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '"' | '\\'))
            {
                let quoted = serde_json::to_string(secret).ok()?;
                if text.contains(&quoted[1..quoted.len() - 1]) {
                    return None;
                }
            }
            overlap = overlap.max(secret.len());
        }
        if !text.contains('"') {
            return (!opaque_escape(text)).then_some(());
        }
        if depth >= 4 {
            return None;
        }

        // Join successive JSON string values of the same field, independent
        // of SSE framing. Metadata cannot interrupt a delta; a mismatching
        // delta cannot be skipped to manufacture a secret from a subsequence.
        let mut fields = std::collections::HashMap::<String, (String, bool)>::new();
        let mut rest = text;
        let mut key = None;
        while let Some(start) = rest.find('"') {
            let gap = &rest[..start];
            if opaque_escape(gap) {
                return None;
            }
            let mut strings =
                serde_json::Deserializer::from_str(&rest[start..]).into_iter::<String>();
            let value = strings.next()?.ok()?;
            let encoded = &rest[start..start + strings.byte_offset()];
            rest = &rest[start + strings.byte_offset()..];
            if rest.trim_start().starts_with(':') {
                if value.len() > 512
                    || (encoded.contains('\\')
                        && (suspicious(&format!("{value}:"))
                            || opaque_escape(&value)
                            || self.credentials().any(|secret| value.contains(secret))))
                {
                    return None;
                }
                key = Some(value);
                continue;
            }
            let field = key.take().filter(|_| gap.trim() == ":").unwrap_or_default();
            if fields.len() >= 1024 && !fields.contains_key(&field) {
                return None;
            }
            let (joined, nested) = fields.entry(field).or_default();
            *nested |= value.contains('"');
            if joined.is_empty() {
                *joined = value;
            } else {
                joined.push_str(&value);
            }
            // Scan long plain fields in batches with overlap. Quoted fragments
            // need the next JSON pass before they can be shortened.
            if !*nested && joined.len() >= 8192.max(overlap.saturating_mul(2)) {
                self.inspect_layer(joined, false, depth + 1, budget)?;
                let from = joined.floor_char_boundary(joined.len() - overlap);
                *joined = joined[from..].to_owned();
            }
        }
        if opaque_escape(rest) {
            return None;
        }
        for (value, _) in fields.into_values() {
            self.inspect_layer(&value, incomplete, depth + 1, budget)?;
        }
        Some(())
    }

    pub fn redact_error(&self, error: &mut PureError) {
        if let PureError::Provider(failure) = error {
            self.text(&mut failure.message);
            for value in [
                &mut failure.code,
                &mut failure.error_type,
                &mut failure.context.request_id,
            ]
            .into_iter()
            .flatten()
            {
                self.text(value);
            }
            if let Some(details) = &mut failure.details {
                self.redact_value(details);
            }
        }
    }

    pub fn redact_value(&self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(text) => self.text(text),
            serde_json::Value::Array(values) => {
                values.iter_mut().for_each(|value| self.redact_value(value))
            }
            serde_json::Value::Object(values) => values
                .values_mut()
                .for_each(|value| self.redact_value(value)),
            _ => {}
        }
    }
}

fn cut_credential(text: &str, secret: &str, raw: bool) -> bool {
    let tail = text.trim_end().as_bytes();
    let min = if raw { 1 } else { 4 };
    (min..=tail.len().min(secret.len())).any(|n| tail.ends_with(&secret.as_bytes()[..n]))
}

// Encoded slash or Unicode outside a decodable literal is ambiguous. A
// Windows path separator, including the start of `\Users`, is not.
fn opaque_escape(text: &str) -> bool {
    text.contains("\\/")
        || text
            .as_bytes()
            .windows(6)
            .any(|w| w.starts_with(b"\\u") && w[2..].iter().all(u8::is_ascii_hexdigit))
}

fn suspicious(text: &str) -> bool {
    use base64::Engine;
    let lower = text.to_ascii_lowercase();
    lower
        .as_bytes()
        .windows(3)
        .any(|w| w[0] == b'%' && w[1..].iter().all(u8::is_ascii_hexdigit))
        || lower
            .as_bytes()
            .windows(4)
            .any(|w| w.starts_with(b"\\x") && w[2..].iter().all(u8::is_ascii_hexdigit))
        || [
            "bearer ",
            "private key",
            "ghp_",
            "github_pat_",
            "?key=",
            "&key=",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
        || lower.match_indices("basic ").any(|(offset, _)| {
            let token = text[offset + "basic ".len()..]
                .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '+' | '/' | '='))
                .next()
                .unwrap_or_default();
            token.len() > 4096
                || base64::engine::general_purpose::STANDARD
                    .decode(token)
                    .is_ok_and(|bytes| bytes.contains(&b':'))
        })
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'))
            .any(|word| {
                word.len() >= 16
                    && ["aiza", "eyjh", "akia"]
                        .iter()
                        .any(|prefix| word.starts_with(prefix))
            })
        || ["sk-", "sk_"].iter().any(|&prefix| {
            lower
                .match_indices(prefix)
                .any(|(i, _)| i == 0 || !lower.as_bytes()[i - 1].is_ascii_alphanumeric())
        })
        || [
            "authorization",
            "cookie",
            "token",
            "secret",
            "secretkey",
            "password",
            "passwd",
            "api-key",
            "api_key",
            "api key",
            "apikey",
            "privatekey",
        ]
        .iter()
        .any(|&key| {
            lower.match_indices(key).any(|(offset, _)| {
                lower[offset + key.len()..]
                    .trim_start_matches(|c: char| {
                        c.is_whitespace() || matches!(c, '\\' | '"' | '\'')
                    })
                    .starts_with([':', '='])
            })
        })
}
