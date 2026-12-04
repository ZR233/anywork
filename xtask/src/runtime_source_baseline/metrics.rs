use serde::Serialize;
use std::{collections::BTreeMap, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Class {
    ProductionRust,
    EmbeddedTest,
    ExternalUnitTest,
    StandaloneTest,
    Benchmark,
    Example,
    BuildScript,
    Generated,
    RuntimeResource,
    LegacyMigrationRust,
    LegacyMigrationResource,
    TestResource,
    IndependentCargoPackage,
    InactiveCfg,
    UnknownRust,
    Other,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Counts {
    pub files: usize,
    pub bytes: usize,
    pub loc: usize,
}

impl Counts {
    fn add(&mut self, other: Self) {
        self.files += other.files;
        self.bytes += other.bytes;
        self.loc += other.loc;
    }
}

#[derive(Default, Serialize)]
pub(super) struct Metrics {
    pub raw: Counts,
    pub by_class: BTreeMap<Class, Counts>,
    pub mixed_files: usize,
    pub mixed_lines: usize,
}

impl Metrics {
    pub(super) fn add(&mut self, other: &Self) {
        self.raw.add(other.raw);
        self.mixed_files += other.mixed_files;
        self.mixed_lines += other.mixed_lines;
        for (&class, &counts) in &other.by_class {
            self.by_class.entry(class).or_default().add(counts);
        }
    }
}

#[derive(Serialize)]
pub(super) struct SpanClass<'a> {
    pub class: Class,
    pub byte_ranges: &'a [Range<usize>],
}

pub(super) fn measure(bytes: &[u8], base: Class, spans: &[SpanClass<'_>]) -> Metrics {
    let raw = Counts {
        files: 1,
        bytes: bytes.len(),
        loc: bytes.split_inclusive(|b| *b == b'\n').count(),
    };
    if spans.is_empty() {
        return Metrics {
            raw,
            by_class: BTreeMap::from([(base, raw)]),
            ..Metrics::default()
        };
    }
    let mut labels = vec![base; bytes.len()];
    for span in spans {
        for range in span.byte_ranges {
            labels[range.clone()].fill(span.class);
        }
    }
    let mut by_class = BTreeMap::<Class, Counts>::new();
    if bytes.is_empty() {
        by_class.insert(base, raw);
    }
    for &class in &labels {
        let part = by_class.entry(class).or_default();
        part.files = 1;
        part.bytes += 1;
    }
    let mut mixed_lines = 0;
    let mut offset = 0;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        let classes = &labels[offset..offset + line.len()];
        offset += line.len();
        let mut mask = 0_u32;
        for (&b, &class) in line.iter().zip(classes) {
            if !b.is_ascii_whitespace() {
                mask |= 1 << class as u32;
            }
        }
        if mask == 0 {
            // The first raw byte owns wholly blank lines; whitespace around a token
            // on a non-blank line never creates a second, spurious LOC owner.
            mask = 1 << classes[0] as u32;
        }
        mixed_lines += usize::from(mask.count_ones() > 1);
        for (&class, part) in &mut by_class {
            part.loc += usize::from(mask & (1 << class as u32) != 0);
        }
    }
    Metrics {
        raw,
        mixed_files: usize::from(by_class.len() > 1),
        mixed_lines,
        by_class,
    }
}
