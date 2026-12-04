use serde_json::Value;
use std::mem::size_of;

const MAX_CALLS: usize = 64;
const SNAPSHOT_BYTES: usize = 256 * 1024;
const MAX_VALUE_DEPTH: usize = 64;

/// Tracks exact candidate values in invocation order, independently of completion order.
/// Losing any evidence disables forwarding for the program without affecting execution.
pub(super) struct Forwarding {
    calls: Vec<Option<Value>>,
    completed: usize,
    remaining_bytes: usize,
}

impl Default for Forwarding {
    fn default() -> Self {
        Self {
            calls: Vec::new(),
            completed: 0,
            remaining_bytes: SNAPSHOT_BYTES,
        }
    }
}

impl Forwarding {
    pub(super) fn begin(&mut self) -> Option<usize> {
        let index = self.calls.len();
        if index == MAX_CALLS {
            self.invalidate();
            return None;
        }
        self.calls.push(None);
        Some(index)
    }

    /// `lua_view` is what the script actually received, not the host's durable JSON.
    pub(super) fn complete(&mut self, index: usize, lua_view: Option<Value>) {
        if lua_view
            .as_ref()
            .is_none_or(|value| fits(value, &mut self.remaining_bytes, MAX_VALUE_DEPTH))
        {
            self.calls[index] = lua_view;
            self.completed += 1;
        } else {
            self.invalidate();
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.remaining_bytes = 0;
    }

    pub(super) fn count(&self, returned: Option<&Value>) -> usize {
        if self.remaining_bytes == 0 || self.completed != self.calls.len() {
            return 0;
        }
        let matches = match returned {
            None => true,
            Some(value) if self.calls.len() == 1 => self.calls[0].as_ref() == Some(value),
            Some(Value::Array(values)) => {
                values.len() == self.calls.len()
                    && self
                        .calls
                        .iter()
                        .map(|value| value.as_ref().unwrap_or(&Value::Null))
                        .eq(values)
            }
            _ => false,
        };
        if matches { self.calls.len() } else { 0 }
    }
}

// Charge values and keys as well as string bytes so arrays of tiny values are bounded too.
fn fits(value: &Value, budget: &mut usize, depth: usize) -> bool {
    if depth == 0 || !charge(budget, size_of::<Value>()) {
        return false;
    }
    match value {
        Value::String(text) => charge(budget, text.len()),
        Value::Array(values) => values.iter().all(|value| fits(value, budget, depth - 1)),
        Value::Object(entries) => entries.iter().all(|(key, value)| {
            charge(budget, size_of::<String>().saturating_add(key.len()))
                && fits(value, budget, depth - 1)
        }),
        _ => true,
    }
}

fn charge(budget: &mut usize, bytes: usize) -> bool {
    let Some(remaining) = budget.checked_sub(bytes) else {
        return false;
    };
    *budget = remaining;
    true
}
