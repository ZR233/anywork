//! Persistent product identities and generation-local wire sequences.

/// A persistent identity with a caller-selected product prefix, unique across restarts.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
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
    fn new_ids_keep_the_prefix_and_use_simple_uuid_v4() {
        let id = super::new_id("thread");
        let value = id.strip_prefix("thread-").unwrap();
        let uuid = uuid::Uuid::parse_str(value).unwrap();
        assert_eq!(uuid.get_version_num(), 4);
        assert_eq!(uuid.simple().to_string(), value);
        assert_eq!(value.len(), 32);
    }
}
