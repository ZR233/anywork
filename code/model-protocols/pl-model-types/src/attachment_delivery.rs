//! Pure attachment negotiation and execution of the chosen file methods.
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    future::Future,
    pin::Pin,
    sync::Arc,
};

use crate::completion::AttachmentModality;

pub type Cause = Box<dyn Error + Send + Sync + 'static>;
pub type Cost = (&'static str, u64);
pub type Group = (&'static str, &'static str);
type Job<'a, P> = Pin<Box<dyn Future<Output = Result<P, MethodFailure>> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    FirstSend,
    Replay,
}

/// Facts for one occurrence. Repeated `source_id`s still occupy separate slots and budgets.
#[derive(Debug, Clone)]
pub struct FileFacts {
    pub slot: usize,
    pub source_id: Arc<str>,
    pub phase: Phase,
    pub modality: AttachmentModality,
    pub media_type: Option<Arc<str>>,
    pub bytes: Option<u64>,
    pub dimensions: Option<(u32, u32)>,
    pub has_safe_url: bool,
    pub may_disclose_location: bool,
    pub has_readable_location: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    pub preference: u16,
    pub costs: Vec<Cost>,
    pub compatible: Vec<Group>,
}

#[derive(Debug, thiserror::Error)]
pub enum MethodFailure {
    #[error("file delivery method unavailable before send: {0}")]
    UnavailableBeforeSend(#[source] Cause),
    #[error("file delivery failed: {0}")]
    Failed(#[source] Cause),
    #[error("file delivery effect is unknown: {0}")]
    UnknownEffect(#[source] Cause),
    #[error("file delivery cancelled")]
    Cancelled,
}

pub trait FileMethod<C: Sync, P: Send>: Send + Sync + 'static {
    fn id(&self) -> &'static str;
    /// Declares every dimension this method may quote. Unbounded dimensions use `u64::MAX`.
    fn cost_keys(&self) -> &[&'static str];
    /// Marks a location representation eligible for the baseline allocation.
    fn is_location(&self) -> bool {
        false
    }
    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause>;
    fn prepare<'a>(
        &'a self,
        io: &'a C,
        file: &'a FileFacts,
    ) -> impl Future<Output = Result<P, MethodFailure>> + Send + 'a;
}

trait ErasedMethod<C, P>: Send + Sync {
    fn id(&self) -> &'static str;
    fn cost_keys(&self) -> &[&'static str];
    fn is_location(&self) -> bool;
    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause>;
    fn run<'a>(&'a self, io: &'a C, file: &'a FileFacts) -> Job<'a, P>;
}

impl<C: Sync, P: Send, T: FileMethod<C, P>> ErasedMethod<C, P> for T {
    fn id(&self) -> &'static str {
        FileMethod::id(self)
    }
    fn cost_keys(&self) -> &[&'static str] {
        FileMethod::cost_keys(self)
    }
    fn is_location(&self) -> bool {
        FileMethod::is_location(self)
    }
    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        FileMethod::quote(self, file)
    }
    fn run<'a>(&'a self, io: &'a C, file: &'a FileFacts) -> Job<'a, P> {
        Box::pin(FileMethod::prepare(self, io, file))
    }
}

pub struct Method<C, P>(Arc<dyn ErasedMethod<C, P>>);

impl<C, P> Clone for Method<C, P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<C: Sync, P: Send> Method<C, P> {
    pub fn new(method: impl FileMethod<C, P>) -> Self {
        Self(Arc::new(method))
    }
    pub fn id(&self) -> &'static str {
        self.0.id()
    }
    pub fn is_location(&self) -> bool {
        self.0.is_location()
    }
    pub fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        self.0.quote(file)
    }
    pub fn prepare<'a>(&'a self, io: &'a C, file: &'a FileFacts) -> Job<'a, P> {
        self.0.run(io, file)
    }
}

/// An ordered policy with fixed budget dimensions. A chosen index belongs to this policy.
pub struct BoundMethods<C, P> {
    ordered: Vec<Method<C, P>>,
    limits: HashMap<&'static str, u64>,
}

impl<C: Sync, P: Send> BoundMethods<C, P> {
    pub fn new(ordered: Vec<Method<C, P>>, limits: Vec<Cost>) -> Result<Self, Cause> {
        let mut budgets = HashMap::new();
        for (key, value) in limits {
            if key.is_empty() || budgets.insert(key, value).is_some() {
                return Err(format!("invalid or duplicate file budget {key:?}").into());
            }
        }
        let mut ids = HashSet::new();
        for method in &ordered {
            if method.id().is_empty() || !ids.insert(method.id()) {
                return Err(format!("invalid or duplicate file method {:?}", method.id()).into());
            }
            let mut keys = HashSet::new();
            for key in method.0.cost_keys() {
                if !budgets.contains_key(key) || !keys.insert(*key) {
                    return Err(format!(
                        "invalid or undeclared file budget {key:?} for {}",
                        method.id()
                    )
                    .into());
                }
            }
        }
        Ok(Self {
            ordered,
            limits: budgets,
        })
    }

    pub fn ordered(&self) -> &[Method<C, P>] {
        &self.ordered
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub slot: usize,
    pub method_index: usize,
    pub reserved: Quote,
}

struct Candidate {
    index: usize,
    location: bool,
    quote: Quote,
}

struct Occurrence<'a> {
    file: &'a FileFacts,
    candidates: Vec<Candidate>,
}

fn occurrence_table<'a, C: Sync, P: Send>(
    files: &'a [FileFacts],
    methods: &BoundMethods<C, P>,
) -> Result<Vec<Occurrence<'a>>, Cause> {
    let mut slots = HashSet::new();
    let mut table = Vec::with_capacity(files.len());
    for file in files {
        if !slots.insert(file.slot) {
            return Err(format!("duplicate attachment slot {}", file.slot).into());
        }
        let mut candidates = Vec::new();
        for (index, method) in methods.ordered.iter().enumerate() {
            let Some(quote) = method.quote(file)? else {
                continue;
            };
            let mut keys = HashSet::new();
            for (key, _) in &quote.costs {
                if !method.0.cost_keys().contains(key) || !keys.insert(key) {
                    return Err(
                        format!("invalid quoted file budget {key:?} for {}", method.id()).into(),
                    );
                }
            }
            let mut groups = HashSet::new();
            if quote
                .compatible
                .iter()
                .any(|(key, value)| key.is_empty() || value.is_empty() || !groups.insert(key))
            {
                return Err(format!("invalid compatibility group for {}", method.id()).into());
            }
            candidates.push(Candidate {
                index,
                location: method.is_location(),
                quote,
            });
        }
        candidates.sort_by_key(|candidate| (candidate.quote.preference, candidate.index));
        table.push(Occurrence { file, candidates });
    }
    table.sort_by_key(|occurrence| (occurrence.file.phase == Phase::Replay, occurrence.file.slot));
    Ok(table)
}

/// Plans the entire batch without opening sources. `excluded` contains `(slot, method_index)`.
pub fn negotiate<C: Sync, P: Send>(
    files: &[FileFacts],
    methods: &BoundMethods<C, P>,
    excluded: &[(usize, usize)],
) -> Result<Vec<Chosen>, Cause> {
    plan(
        &occurrence_table(files, methods)?,
        &methods.limits,
        &excluded.iter().copied().collect(),
    )
}

fn plan(
    table: &[Occurrence<'_>],
    limits: &HashMap<&'static str, u64>,
    excluded: &HashSet<(usize, usize)>,
) -> Result<Vec<Chosen>, Cause> {
    let options: Vec<Vec<_>> = table
        .iter()
        .map(|row| {
            row.candidates
                .iter()
                .filter(|candidate| !excluded.contains(&(row.file.slot, candidate.index)))
                .collect()
        })
        .collect();
    let baseline: Vec<_> = options
        .iter()
        .map(|options| Some(options.iter().any(|candidate| candidate.location)))
        .collect();
    let mut required_location = vec![None; table.len()];
    // Direct delivery can use less of a budget dimension than the location baseline.
    let mut chosen = solve(&options, &baseline, limits)
        .or_else(|| solve(&options, &required_location, limits))
        .ok_or("attachment batch has no compatible delivery plan within its budgets")?;
    for index in 0..table.len() {
        // Fix each decision in priority order while leaving later slots free to make it fit.
        if chosen[index].location && options[index].iter().any(|candidate| !candidate.location) {
            required_location[index] = Some(false);
            if let Some(upgraded) = solve(&options, &required_location, limits) {
                chosen = upgraded;
            }
        }
        required_location[index] = Some(chosen[index].location);
    }
    let mut result: Vec<_> = table
        .iter()
        .zip(chosen)
        .map(|(row, candidate)| Chosen {
            slot: row.file.slot,
            method_index: candidate.index,
            reserved: candidate.quote.clone(),
        })
        .collect();
    result.sort_by_key(|choice| choice.slot);
    Ok(result)
}

/// Reconsiders earlier representations when a later occurrence narrows a compatibility group.
/// The explicit search stack keeps request size independent of the thread stack.
fn solve<'a>(
    options: &[Vec<&'a Candidate>],
    required_location: &[Option<bool>],
    limits: &HashMap<&'static str, u64>,
) -> Option<Vec<&'a Candidate>> {
    let suffix = minimum_remaining_costs(options, required_location, limits)?;
    let mut totals = HashMap::<_, u64>::new();
    let mut groups = HashMap::<_, (_, u64)>::new();
    let mut next = vec![0; options.len()];
    let mut selected: Vec<&Candidate> = Vec::with_capacity(options.len());
    while selected.len() < options.len() {
        let depth = selected.len();
        let candidate = options[depth].get(next[depth]);
        let Some(&candidate) = candidate else {
            next[depth] = 0;
            let previous = selected.pop()?;
            for &(key, cost) in &previous.quote.costs {
                *totals.get_mut(key).expect("reserved cost") -= cost;
            }
            for &(key, _) in &previous.quote.compatible {
                let (_, count) = groups.get_mut(key).expect("reserved group");
                *count -= 1;
                if *count == 0 {
                    groups.remove(key);
                }
            }
            continue;
        };
        next[depth] += 1;
        if required_location[depth].is_some_and(|location| location != candidate.location)
            || limits.iter().any(|(&key, &limit)| {
                let cost = candidate
                    .quote
                    .costs
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map_or(0, |(_, cost)| *cost);
                totals
                    .get(key)
                    .copied()
                    .unwrap_or_default()
                    .checked_add(cost)
                    .and_then(|total| total.checked_add(suffix[depth + 1][key]))
                    .is_none_or(|total| total > limit)
            })
            || candidate.quote.compatible.iter().any(|&(key, value)| {
                groups
                    .get(key)
                    .is_some_and(|&(selected, _)| selected != value)
            })
        {
            continue;
        }
        for &(key, cost) in &candidate.quote.costs {
            *totals.entry(key).or_default() += cost;
        }
        for &(key, value) in &candidate.quote.compatible {
            groups.entry(key).or_insert((value, 0)).1 += 1;
        }
        selected.push(candidate);
    }
    Some(selected)
}

/// A lower bound rules out over-budget suffixes before exploring alternate representations.
fn minimum_remaining_costs(
    options: &[Vec<&Candidate>],
    required_location: &[Option<bool>],
    limits: &HashMap<&'static str, u64>,
) -> Option<Vec<HashMap<&'static str, u64>>> {
    let mut suffix = vec![
        limits
            .keys()
            .map(|&key| (key, 0_u64))
            .collect::<HashMap<_, _>>();
        options.len() + 1
    ];
    for (index, candidates) in options.iter().enumerate().rev() {
        for (&key, &limit) in limits {
            let minimum = candidates
                .iter()
                .filter(|candidate| {
                    required_location[index].is_none_or(|location| location == candidate.location)
                })
                .map(|candidate| {
                    candidate
                        .quote
                        .costs
                        .iter()
                        .find(|(name, _)| *name == key)
                        .map_or(0, |(_, cost)| *cost)
                })
                .min()?;
            let total = suffix[index + 1][key].checked_add(minimum)?;
            if total > limit {
                return None;
            }
            suffix[index].insert(key, total);
        }
    }
    Some(suffix)
}

/// Prepares a complete batch. Confirmed unavailability can trigger a different selection.
/// Successful preparations are retained across replans, including remote effects.
pub async fn prepare_batch<C: Sync, P: Send>(
    io: &C,
    files: &[FileFacts],
    methods: &BoundMethods<C, P>,
) -> Result<Vec<P>, MethodFailure> {
    let table = occurrence_table(files, methods).map_err(MethodFailure::Failed)?;
    let facts: HashMap<_, _> = files.iter().map(|fact| (fact.slot, fact)).collect();
    let mut excluded = HashSet::new();
    let mut prepared = HashMap::new();
    let mut unavailable = None;
    'replan: loop {
        let choices = plan(&table, &methods.limits, &excluded)
            .map_err(|error| unavailable.take().unwrap_or(MethodFailure::Failed(error)))?;
        for choice in &choices {
            let key = (choice.slot, choice.method_index);
            if prepared.contains_key(&key) {
                continue;
            }
            match methods.ordered[choice.method_index]
                .prepare(io, facts[&choice.slot])
                .await
            {
                Ok(part) => {
                    prepared.insert(key, part);
                }
                Err(error @ MethodFailure::UnavailableBeforeSend(_)) => {
                    excluded.insert(key);
                    for row in &table {
                        for candidate in &row.candidates {
                            if candidate.index == choice.method_index
                                && candidate
                                    .quote
                                    .compatible
                                    .iter()
                                    .any(|group| choice.reserved.compatible.contains(group))
                            {
                                excluded.insert((row.file.slot, candidate.index));
                            }
                        }
                    }
                    unavailable = Some(error);
                    continue 'replan;
                }
                Err(error) => return Err(error),
            }
        }
        return Ok(choices
            .iter()
            .map(|choice| {
                prepared
                    .remove(&(choice.slot, choice.method_index))
                    .expect("selected part prepared")
            })
            .collect());
    }
}

#[cfg(test)]
mod tests;
