//! Adapted from earendil-works/pi@815562072d, packages/codemode/src/ranking.ts.
//! Copyright (c) 2026 Earendil Inc. See PI-LICENSE.
use super::ToolCatalogEntry;
use icu_segmenter::WordSegmenter;
use pl_agent_tool::InputFormat;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const K1: f64 = 1.2;
const B: f64 = 0.75;
const NAME_WEIGHT: f64 = 3.0;
const GROUP_WEIGHT: f64 = 0.5;

fn terms(text: &str) -> Vec<String> {
    let mut normalized = String::with_capacity(text.len());
    let mut chars = text.nfc().peekable();
    let mut prev = ' ';
    while let Some(c) = chars.next() {
        if c.is_ascii_uppercase()
            && (prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase()
                    && chars.peek().is_some_and(char::is_ascii_lowercase)))
        {
            normalized.push(' ');
        }
        if c.is_alphanumeric() || is_combining_mark(c) {
            normalized.extend(c.to_lowercase());
        } else {
            normalized.push(' ');
        }
        prev = c;
    }
    if normalized.is_ascii() {
        return normalized
            .split_ascii_whitespace()
            .filter_map(term)
            .collect();
    }
    let segmenter = WordSegmenter::new_dictionary(Default::default());
    let mut start = 0;
    segmenter
        .segment_str(&normalized)
        .filter_map(|end| {
            let word = &normalized[start..end];
            start = end;
            term(word.trim())
        })
        .collect()
}

fn term(word: &str) -> Option<String> {
    if matches!(
        word,
        "" | "a"
            | "an"
            | "and"
            | "are"
            | "as"
            | "at"
            | "be"
            | "by"
            | "for"
            | "from"
            | "in"
            | "is"
            | "it"
            | "of"
            | "on"
            | "or"
            | "that"
            | "the"
            | "this"
            | "to"
            | "with"
    ) {
        return None;
    }
    if word.is_ascii() {
        if word.len() > 4
            && let Some(base) = word.strip_suffix("ies")
        {
            return Some(format!("{base}y"));
        }
        if word.len() > 4
            && ["ches", "shes", "sses", "xes", "zes"]
                .iter()
                .any(|s| word.ends_with(s))
        {
            return Some(word[..word.len() - 2].into());
        }
        if word.len() > 3
            && !word.ends_with("ss")
            && let Some(base) = word.strip_suffix('s')
        {
            return Some(base.into());
        }
    }
    Some(word.into())
}

// Only reachable input fields describe callable capabilities. Never fetch external references.
fn schema_text(root: &Value, text: &mut String) {
    let mut pending = vec![root];
    let mut seen = HashSet::new();
    while let Some(schema) = pending.pop() {
        if !seen.insert(std::ptr::from_ref(schema)) {
            continue;
        }
        if let Some(target) = schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix('#'))
            .and_then(|p| root.pointer(p))
        {
            pending.push(target);
        }
        if let Some(description) = schema.get("description").and_then(Value::as_str) {
            text.push(' ');
            text.push_str(description);
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (key, child) in properties {
                text.push(' ');
                text.push_str(key);
                pending.push(child);
            }
        }
        pending.extend(schema.get("items"));
        for key in ["anyOf", "oneOf", "allOf"] {
            if let Some(variants) = schema.get(key).and_then(Value::as_array) {
                pending.extend(variants);
            }
        }
    }
}

fn normalize(name: &str) -> String {
    name.trim()
        .to_lowercase()
        .replace(|c: char| !c.is_alphanumeric() && c != '$', "_")
}

struct Document<'a> {
    entry: &'a ToolCatalogEntry,
    names: HashSet<String>,
    group: HashSet<String>,
    counts: HashMap<String, usize>,
    length: usize,
    exact: bool,
    local: bool,
}

impl<'a> Document<'a> {
    fn new(
        entry: &'a ToolCatalogEntry,
        query: &str,
        words: &BTreeSet<String>,
        grouped: bool,
    ) -> Self {
        let definition = &entry.declaration.definition;
        let mut text = definition.description().to_owned();
        if let InputFormat::JsonSchema(schema) = definition.input() {
            schema_text(schema, &mut text);
        }
        let tokens = terms(&text);
        let length = tokens.len();
        let mut counts = HashMap::new();
        for token in tokens {
            if words.contains(&token) {
                *counts.entry(token).or_default() += 1;
            }
        }
        let mut names = HashSet::new();
        let mut exact = false;
        let mut local = false;
        let id = entry.declaration.tool_id.as_str();
        for name in
            std::iter::once(id).chain((id != definition.name()).then_some(definition.name()))
        {
            let normalized = normalize(name);
            exact |= normalized == query
                || normalized
                    .strip_suffix(query)
                    .is_some_and(|s| s.ends_with("__"));
            let (prefix, local_name) = name.rsplit_once("__").unwrap_or(("", name));
            if !prefix.is_empty() {
                names.extend(terms(prefix));
            }
            let parts = terms(local_name);
            local |= !parts.is_empty() && parts.iter().all(|part| words.contains(part));
            names.extend(parts);
        }
        let group = if grouped {
            HashSet::new()
        } else {
            terms(&entry.group).into_iter().collect()
        };
        Self {
            entry,
            names,
            group,
            counts,
            length,
            exact,
            local,
        }
    }

    fn contains(&self, word: &str) -> bool {
        self.names.contains(word) || self.counts.contains_key(word) || self.group.contains(word)
    }
}

/// Only authorized candidates in the selected group contribute to document frequencies.
/// Stable sorting preserves the caller's ID order even when scores tie across pages.
pub(super) fn rank(entries: &mut Vec<&ToolCatalogEntry>, query: &str, grouped: bool) {
    let words = terms(query).into_iter().collect::<BTreeSet<_>>();
    let query = normalize(query);
    if words.is_empty() || entries.is_empty() {
        entries.clear();
        return;
    }
    let docs = entries
        .drain(..)
        .map(|e| Document::new(e, &query, &words, grouped))
        .collect::<Vec<_>>();
    let n = docs.len() as f64;
    let average = docs.iter().map(|d| d.length).sum::<usize>() as f64 / n;
    let average = if average == 0.0 { 1.0 } else { average };
    let weights = words
        .iter()
        .map(|word| {
            let frequency = docs.iter().filter(|d| d.contains(word)).count() as f64;
            (word, ((n - frequency + 0.5) / (frequency + 0.5)).ln_1p())
        })
        .collect::<Vec<_>>();
    let bonus: f64 = weights.iter().map(|(_, weight)| weight).sum();
    let mut matches = Vec::new();
    for doc in docs {
        let norm = K1 * (1.0 - B + B * doc.length as f64 / average);
        let mut score = 0.0;
        let mut covered = 0;
        for &(word, idf) in &weights {
            if !doc.contains(word) {
                continue;
            }
            covered += 1;
            let count = doc.counts.get(word).copied().unwrap_or_default() as f64;
            score += idf
                * (NAME_WEIGHT * f64::from(doc.names.contains(word))
                    + GROUP_WEIGHT * f64::from(doc.group.contains(word))
                    + (K1 + 1.0) * count / (count + norm));
        }
        // An exact name can have different camel-case boundaries in the query.
        if covered > 0 || doc.exact {
            if doc.local {
                score += bonus;
            }
            matches.push((doc.exact, covered, score, doc.entry));
        }
    }
    matches.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(b.2.total_cmp(&a.2)));
    entries.extend(matches.into_iter().map(|(_, _, _, entry)| entry));
}
