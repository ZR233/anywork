use serde_json::Value;
use std::mem::size_of;

const MAX_CALLS: usize = 64;
const SNAPSHOT_BYTES: usize = 256 * 1024;
const MAX_VALUE_DEPTH: usize = 64;

/// Tracks exact candidate values in invocation order, independently of completion order.
/// Losing any evidence disables forwarding for the program without affecting execution.
pub(super) struct Forwarding {
    calls: Vec<Call>,
    completed: usize,
    remaining_bytes: usize,
}

#[derive(Default)]
struct Call {
    value: Option<Value>,
    process: Option<String>,
    completed: bool,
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
        self.calls.push(Call::default());
        Some(index)
    }

    /// A spawn receipt is only an identity, never the child operation's result.
    pub(super) fn spawned(&mut self, index: usize, pid: String) {
        if self
            .calls
            .iter()
            .any(|call| call.process.as_ref() == Some(&pid))
            || !charge(&mut self.remaining_bytes, pid.len())
        {
            self.invalidate();
            return;
        }
        self.calls[index].process = Some(pid);
    }

    /// Only a confirmed terminal observation of this program's own spawn can
    /// replace that spawn's pending candidate. Repeated waits add no new call.
    pub(super) fn observed_process(&mut self, pid: &str, lua_view: Value) {
        let Some(index) = self
            .calls
            .iter()
            .position(|call| call.process.as_deref() == Some(pid))
        else {
            return;
        };
        if self.calls[index].completed {
            if self.calls[index].value.as_ref() != Some(&lua_view) {
                self.invalidate();
            }
            return;
        }
        self.complete(index, Some(lua_view));
    }

    /// `lua_view` is what the script actually received, not the host's durable JSON.
    pub(super) fn complete(&mut self, index: usize, lua_view: Option<Value>) {
        if lua_view
            .as_ref()
            .is_none_or(|value| fits(value, &mut self.remaining_bytes, MAX_VALUE_DEPTH))
        {
            self.calls[index].value = lua_view;
            self.calls[index].completed = true;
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
            None => self.calls.iter().all(|call| call.process.is_none()),
            Some(value) if self.calls.len() == 1 => self.calls[0].value.as_ref() == Some(value),
            Some(Value::Array(values)) => {
                values.len() == self.calls.len()
                    && self
                        .calls
                        .iter()
                        .map(|call| call.value.as_ref().unwrap_or(&Value::Null))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn process_proof_is_bounded_and_never_accepts_an_unobserved_handle() {
        let mut forwarding = Forwarding::default();
        let index = forwarding.begin().unwrap();
        forwarding.spawned(index, "task:p".into());
        assert_eq!(forwarding.count(Some(&json!("task:p"))), 0);
        assert_eq!(forwarding.count(None), 0);
        let oversized = json!({"stdout": "x".repeat(SNAPSHOT_BYTES)});
        forwarding.observed_process("task:p", oversized.clone());
        assert_eq!(forwarding.count(Some(&oversized)), 0);

        let mut forwarding = Forwarding::default();
        for n in 0..MAX_CALLS {
            let index = forwarding.begin().unwrap();
            forwarding.spawned(index, format!("task:p{n}"));
            forwarding.observed_process(&format!("task:p{n}"), json!({"n":n}));
        }
        assert!(forwarding.begin().is_none());
        let returned = Value::Array((0..MAX_CALLS).map(|n| json!({"n":n})).collect());
        assert_eq!(forwarding.count(Some(&returned)), 0);
    }

    #[test]
    fn repeated_observation_must_match_the_first_complete_value() {
        let mut forwarding = Forwarding::default();
        let index = forwarding.begin().unwrap();
        forwarding.spawned(index, "task:p".into());
        let value = json!({"pid":"task:p","stdout":"unchanged"});
        forwarding.observed_process("task:p", value.clone());
        forwarding.observed_process("task:p", value.clone());
        assert_eq!(forwarding.count(Some(&value)), 1);
        forwarding.observed_process("task:p", json!({"stdout":"unchanged"}));
        assert_eq!(forwarding.count(Some(&value)), 0);
    }
}
