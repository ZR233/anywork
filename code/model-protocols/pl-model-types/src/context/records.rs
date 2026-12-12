//! Immutable context versions. Only the ordered records cross a persistence boundary.
//! The derived indexes always identify the first occurrence, including while validating
//! untrusted snapshots that may contain duplicates.
use super::{ContextRecord, ContextSource};
use crate::model::ModelToolCall;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, ops::Index, sync::Arc};

#[derive(Clone, Default)]
pub struct ContextRecords(Arc<Records>);

#[derive(Clone, Default)]
struct Records {
    ordered: imbl::Vector<Arc<ContextRecord>>,
    ids: imbl::HashMap<Arc<str>, usize>,
    calls: imbl::HashMap<Arc<str>, (usize, usize)>,
    results: imbl::HashMap<Arc<str>, usize>,
    // A marker proves direct append ancestry without keeping an old version alive.
    // Cache only the state of the digest before the closing record-array delimiter.
    // A fork inherits the previous checkpoint by value, never a link to the old root.
    prefix: Option<(usize, Arc<sha2::Sha256>)>,
    digest: std::sync::OnceLock<Arc<sha2::Sha256>>,
    marker: Arc<()>,
    appended_to: Option<Arc<()>>,
}

impl Records {
    fn index(&mut self, pos: usize) {
        let record = &self.ordered[pos];
        if self
            .ids
            .get(record.id.as_str())
            .is_none_or(|old| *old >= pos)
        {
            self.ids.insert(Arc::from(record.id.as_str()), pos);
        }
        for (ordinal, call) in record.tool_calls.iter().enumerate() {
            if self
                .calls
                .get(call.call_id.as_str())
                .is_none_or(|old| *old >= (pos, ordinal))
            {
                self.calls
                    .insert(Arc::from(call.call_id.as_str()), (pos, ordinal));
            }
        }
        if let ContextSource::ToolResult { call_id, .. } = &record.source
            && self
                .results
                .get(call_id.as_str())
                .is_none_or(|old| *old >= pos)
        {
            self.results.insert(Arc::from(call_id.as_str()), pos);
        }
    }
}

impl ContextRecords {
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn len(&self) -> usize {
        self.0.ordered.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.ordered.is_empty()
    }
    pub fn get(&self, index: usize) -> Option<&ContextRecord> {
        self.0.ordered.get(index).map(Arc::as_ref)
    }
    pub fn first(&self) -> Option<&ContextRecord> {
        self.get(0)
    }
    pub fn last(&self) -> Option<&ContextRecord> {
        self.0.ordered.back().map(Arc::as_ref)
    }
    pub fn iter(
        &self,
    ) -> impl DoubleEndedIterator<Item = &ContextRecord> + ExactSizeIterator + Clone {
        self.0.ordered.iter().map(Arc::as_ref)
    }
    pub fn contains_id(&self, id: &str) -> bool {
        self.0.ids.contains_key(id)
    }
    /// Return the first occurrence, even if an untrusted batch reuses an identity.
    pub fn record_position(&self, id: &str) -> Option<usize> {
        self.0.ids.get(id).copied()
    }
    pub fn get_by_id(&self, id: &str) -> Option<&ContextRecord> {
        self.get(self.record_position(id)?)
    }
    pub fn call_rank(&self, id: &str) -> Option<(usize, usize)> {
        self.0.calls.get(id).copied()
    }
    pub fn call_record(&self, id: &str) -> Option<&ContextRecord> {
        self.get(self.call_rank(id)?.0)
    }
    pub fn call(&self, id: &str) -> Option<&ModelToolCall> {
        let (pos, ordinal) = self.call_rank(id)?;
        self.get(pos)?.tool_calls.get(ordinal)
    }
    pub fn result(&self, id: &str) -> Option<&ContextRecord> {
        self.get(*self.0.results.get(id)?)
    }
    /// Position of a completed result in this immutable revision.
    pub fn result_position(&self, id: &str) -> Option<usize> {
        self.0.results.get(id).copied()
    }
    /// Share the newly appended payloads with history, without walking the frozen prefix.
    pub fn suffix(&self, start: usize) -> Self {
        let mut out = Self::default();
        out.extend_shared((start..self.len()).map(|i| Arc::clone(&self.0.ordered[i])));
        out
    }
    pub fn directly_extends(&self, base: &Self) -> bool {
        self.ptr_eq(base)
            || self
                .0
                .appended_to
                .as_ref()
                .is_some_and(|m| Arc::ptr_eq(m, &base.0.marker))
    }
    pub fn starts_with(&self, base: &Self) -> bool {
        self.directly_extends(base)
            || (base.len() <= self.len() && self.iter().take(base.len()).eq(base.iter()))
    }
    /// A new context boundary shares retained payloads and rebuilds only their indexes.
    pub fn filtered(&self, mut keep: impl FnMut(&ContextRecord) -> bool) -> Self {
        let mut out = Self::default();
        out.extend_shared(self.0.ordered.iter().filter(|r| keep(r)).cloned());
        out
    }
    pub fn to_vec(&self) -> Vec<ContextRecord> {
        self.iter().cloned().collect()
    }

    pub(crate) fn input_checkpoint(&self, count: usize) -> Option<(usize, sha2::Sha256)> {
        if count == self.len()
            && let Some(hash) = self.0.digest.get()
        {
            return Some((count, hash.as_ref().clone()));
        }
        self.0
            .prefix
            .as_ref()
            .filter(|(n, _)| *n <= count)
            .map(|(n, h)| (*n, h.as_ref().clone()))
    }
    pub(crate) fn remember_input(&self, hash: &sha2::Sha256) {
        self.0.digest.get_or_init(|| Arc::new(hash.clone()));
    }

    fn extend_shared(&mut self, records: impl IntoIterator<Item = Arc<ContextRecord>>) {
        let inner = Arc::make_mut(&mut self.0);
        if let Some(digest) = inner.digest.take() {
            inner.prefix = Some((inner.ordered.len(), digest));
        }
        inner.appended_to = Some(std::mem::take(&mut inner.marker));
        for record in records {
            let pos = inner.ordered.len();
            inner.ordered.push_back(record);
            inner.index(pos);
        }
    }
    pub fn push(&mut self, record: ContextRecord) {
        self.extend_shared([Arc::new(record)]);
    }
    pub fn append(&mut self, records: &Self) {
        self.extend_shared(records.0.ordered.iter().cloned());
    }
    /// Insert into an unfinished batch. Later records move one place, so update their
    /// positions back-to-front before indexing the incoming result.
    pub fn insert(&mut self, pos: usize, record: ContextRecord) {
        if pos == self.len() {
            self.push(record);
            return;
        }
        let inner = Arc::make_mut(&mut self.0);
        inner.digest.take();
        if inner.prefix.as_ref().is_some_and(|(n, _)| *n > pos) {
            inner.prefix = None;
        }
        inner.appended_to = None;
        inner.marker = Arc::default();
        for i in (pos..inner.ordered.len()).rev() {
            let r = &inner.ordered[i];
            if let Some(p) = inner.ids.get_mut(r.id.as_str())
                && *p == i
            {
                *p += 1;
            }
            for c in &r.tool_calls {
                if let Some(p) = inner.calls.get_mut(c.call_id.as_str())
                    && p.0 == i
                {
                    p.0 += 1;
                }
            }
            if let ContextSource::ToolResult { call_id, .. } = &r.source
                && let Some(p) = inner.results.get_mut(call_id.as_str())
                && *p == i
            {
                *p += 1;
            }
        }
        inner.ordered.insert(pos, Arc::new(record));
        inner.index(pos);
    }
}
impl Extend<ContextRecord> for ContextRecords {
    fn extend<I: IntoIterator<Item = ContextRecord>>(&mut self, records: I) {
        self.extend_shared(records.into_iter().map(Arc::new));
    }
}
impl FromIterator<ContextRecord> for ContextRecords {
    fn from_iter<I: IntoIterator<Item = ContextRecord>>(iter: I) -> Self {
        let mut out = Self::default();
        out.extend(iter);
        out
    }
}
impl From<Vec<ContextRecord>> for ContextRecords {
    fn from(records: Vec<ContextRecord>) -> Self {
        records.into_iter().collect()
    }
}
impl<const N: usize> From<[ContextRecord; N]> for ContextRecords {
    fn from(records: [ContextRecord; N]) -> Self {
        records.into_iter().collect()
    }
}
impl Index<usize> for ContextRecords {
    type Output = ContextRecord;
    fn index(&self, i: usize) -> &ContextRecord {
        &self.0.ordered[i]
    }
}
impl fmt::Debug for ContextRecords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}
impl PartialEq for ContextRecords {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other) || self.0.ordered == other.0.ordered
    }
}
impl Eq for ContextRecords {}
impl Serialize for ContextRecords {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.iter())
    }
}
impl<'de> Deserialize<'de> for ContextRecords {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Vec::<ContextRecord>::deserialize(d).map(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn result(n: usize) -> ContextRecord {
        ContextRecord {
            id: format!("result-{n}"),
            turn_id: None,
            source: ContextSource::ToolResult {
                call_id: n.to_string(),
                tool_id: "tool".into(),
            },
            content: Vec::new(),
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        }
    }
    #[test]
    fn ordered_versions_share_payloads_without_pinning_a_replaced_root() {
        let base: ContextRecords = (0..1024).map(result).collect();
        let root = Arc::downgrade(&base.0);
        let mut extended = base.clone();
        extended.push(result(1025));
        assert!(extended.starts_with(&base));
        assert!(std::ptr::eq(&base[1023], &extended[1023]));
        assert_eq!(extended.suffix(base.len()), [result(1025)].into());
        drop(base);
        assert!(root.upgrade().is_none());
        let previous = extended.clone();
        extended.insert(1024, result(1024));
        assert!(!extended.starts_with(&previous));
        assert_eq!(previous.result_position("1025"), Some(1024));
        assert_eq!(extended.result_position("1025"), Some(1025));
        assert_eq!(extended.record_position("result-1024"), Some(1024));
        assert!(std::ptr::eq(&previous[1024], &extended[1025]));
        let wire = serde_json::to_vec(&extended).unwrap();
        assert_eq!(wire, serde_json::to_vec(&extended.to_vec()).unwrap());
        let loaded: ContextRecords = serde_json::from_slice(&wire).unwrap();
        assert_eq!(loaded, extended);
        assert_eq!(loaded.result("1025"), Some(&result(1025)));
    }
}
