//! Process-unique product identity generation shared by the owners that mint ids.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One process-unique identity with a caller-selected product prefix.
pub fn new_id(prefix: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{now:x}-{seq:x}")
}

/// Canonical wire codec for an execution generation and its positive local sequence.
/// Domain owners add their own namespace, target, and authorization checks around this value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationSequence {
    generation: String,
    sequence: std::num::NonZeroU64,
}

impl GenerationSequence {
    pub fn new(generation: &str, sequence: std::num::NonZeroU64) -> Option<Self> {
        (!generation.is_empty() && !generation.contains(':')).then(|| Self {
            generation: generation.to_owned(),
            sequence,
        })
    }

    pub fn parse(value: &str) -> Option<Self> {
        let (generation, sequence) = value.rsplit_once(':')?;
        let sequence = sequence.parse::<u64>().ok()?;
        let sequence = std::num::NonZeroU64::new(sequence)?;
        let parsed = Self::new(generation, sequence)?;
        (parsed.encode() == value).then_some(parsed)
    }

    pub fn generation(&self) -> &str {
        &self.generation
    }

    pub fn sequence(&self) -> std::num::NonZeroU64 {
        self.sequence
    }

    pub fn encode(&self) -> String {
        format!("{}:{}", self.generation, self.sequence)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    #[test]
    fn generation_sequence_round_trips_canonical_pairs() {
        let pair =
            super::GenerationSequence::new("generation-a", NonZeroU64::new(27).unwrap()).unwrap();
        assert_eq!(pair.encode(), "generation-a:27");
        assert_eq!(
            super::GenerationSequence::parse("generation-a:27"),
            Some(pair)
        );
        for malformed in ["generation-a:0", "generation-a:027", ":1", "generation:a:1"] {
            assert!(
                super::GenerationSequence::parse(malformed).is_none(),
                "{malformed}"
            );
        }
    }

    #[test]
    fn new_ids_keep_the_prefix_and_stay_process_unique() {
        let first = super::new_id("thread");
        let second = super::new_id("thread");
        assert!(first.starts_with("thread-"));
        assert!(second.starts_with("thread-"));
        assert_ne!(first, second);
    }
}
