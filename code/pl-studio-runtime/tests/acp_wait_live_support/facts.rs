//! Narrow acceptance facts; the metrics reducer remains independent.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn facts(records: &[Value]) -> impl Iterator<Item = &Value> {
    records
        .iter()
        .filter(|r| r["kind"] == "acp_wait_fact" && r["version"] == 1)
}

pub fn accepted(
    records: &[Value],
    caller: &str,
    runtime_instance: u64,
    expected: usize,
) -> Option<BTreeSet<String>> {
    let refs = accepted_child_refs(records, caller, runtime_instance);
    (refs.len() == expected).then_some(refs)
}

pub fn accepted_child_refs(
    records: &[Value],
    caller: &str,
    runtime_instance: u64,
) -> BTreeSet<String> {
    facts(records)
        .filter(|r| {
            r["fact"] == "childAccepted"
                && r["callerAgentId"] == caller
                && r["runtimeInstance"].as_u64() == Some(runtime_instance)
        })
        .filter_map(|r| {
            r["runRef"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .collect()
}

/// Match the product's actual all result against independently published reports.
pub fn all_wait_exact(
    records: &[Value],
    caller: &str,
    instance: u64,
    run: &Value,
    refs: &BTreeSet<String>,
) -> bool {
    let Some(published) = report_pairs(records, refs) else {
        return false;
    };
    facts(records)
        .filter(|r| {
            r["fact"] == "allWaitSettled"
                && r["callerAgentId"] == caller
                && r["runtimeInstance"].as_u64() == Some(instance)
                && &r["run"] == run
                && r["correlation"].as_str().is_some_and(|v| !v.is_empty())
        })
        .any(|r| {
            let Some(targets) = r["settledTargets"].as_array() else {
                return false;
            };
            let mut pairs = BTreeMap::new();
            for target in targets {
                let (Some(run), Some(report)) =
                    (target["runRef"].as_str(), target["reportRef"].as_str())
                else {
                    return false;
                };
                if pairs.insert(run.to_owned(), report.to_owned()).is_some() {
                    return false;
                }
            }
            pairs == published
        })
}

/// Target identity is supplied by an independent receipt, never inferred from
/// the trace's textual prefix. A TaskId may itself start with `task:`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExactTarget {
    Program(String),
    ChildRun(String),
}

impl ExactTarget {
    fn trace_value(&self) -> String {
        match self {
            Self::Program(id) => format!("task:{id}"),
            Self::ChildRun(id) => format!("run:{id}"),
        }
    }
}

fn matching_park<'a>(
    records: &'a [Value],
    origin: &Value,
    targets: &BTreeSet<ExactTarget>,
    phase: &str,
) -> impl Iterator<Item = &'a Value> {
    let expected: BTreeSet<_> = targets.iter().map(ExactTarget::trace_value).collect();
    facts(records).filter(move |r| {
        if r["fact"] != phase || &r["origin"] != origin {
            return false;
        }
        let Some(values) = r["targets"].as_array() else {
            return false;
        };
        let actual: Option<BTreeSet<_>> = values
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect();
        actual.as_ref() == Some(&expected) && values.len() == expected.len()
    })
}

pub type ParkKey = (String, String);

/// Resolve the registered target set only through independently accepted facts.
pub fn registered_targets(
    records: &[Value],
    origin: &Value,
    accepted: &BTreeSet<ExactTarget>,
) -> Option<BTreeSet<ExactTarget>> {
    let registration =
        facts(records).find(|r| r["fact"] == "parkRegistered" && &r["origin"] == origin)?;
    let values = registration["targets"].as_array()?;
    let found: BTreeSet<_> = accepted
        .iter()
        .filter(|target| values.iter().any(|v| v == &target.trace_value()))
        .cloned()
        .collect();
    (!found.is_empty() && found.len() == values.len()).then_some(found)
}

pub fn exact_park_key(
    records: &[Value],
    origin: &Value,
    targets: &BTreeSet<ExactTarget>,
    phase: &str,
) -> Option<ParkKey> {
    if targets.is_empty() {
        return None;
    }
    let mut records = matching_park(records, origin, targets, phase);
    let first = records.next()?;
    let id = first["parkId"].as_str().filter(|id| !id.is_empty())?;
    let generation = first["generation"].as_str().filter(|id| !id.is_empty())?;
    records
        .all(|r| r["parkId"] == id && r["generation"] == generation)
        .then(|| (id.to_owned(), generation.to_owned()))
}

pub fn has_registration(records: &[Value], origin: &Value) -> bool {
    has_park_fact(records, origin, "parkRegistered")
}

pub fn has_park_fact(records: &[Value], origin: &Value, phase: &str) -> bool {
    facts(records).any(|r| r["fact"] == phase && &r["origin"] == origin)
}

pub fn registration_count(records: &[Value], origin: &Value) -> usize {
    facts(records)
        .filter(|r| r["fact"] == "parkRegistered" && &r["origin"] == origin)
        .map(|r| (&r["parkId"], &r["generation"], &r["targets"]))
        .fold(Vec::new(), |mut distinct, row| {
            if !distinct.contains(&row) {
                distinct.push(row);
            }
            distinct
        })
        .len()
}

pub fn exact_phase(
    records: &[Value],
    origin: &Value,
    targets: &BTreeSet<ExactTarget>,
    phase: &str,
    key: &ParkKey,
) -> bool {
    matching_park(records, origin, targets, phase)
        .any(|r| r["parkId"] == key.0 && r["generation"] == key.1)
}

/// Distinct SDK run identities claimed for the same exact park; duplicates are replays.
pub fn admissions<'a>(
    records: &'a [Value],
    origin: &Value,
    targets: &BTreeSet<ExactTarget>,
    key: &ParkKey,
) -> Vec<&'a Value> {
    let mut admissions = Vec::new();
    for record in matching_park(records, origin, targets, "parkAdmitted")
        .filter(|r| r["parkId"] == key.0 && r["generation"] == key.1)
    {
        let run = &record["continuation"];
        if !admissions.contains(&run) {
            admissions.push(run);
        }
    }
    admissions
}

pub fn child_targets(refs: &BTreeSet<String>) -> BTreeSet<ExactTarget> {
    refs.iter().cloned().map(ExactTarget::ChildRun).collect()
}

/// Successful run_code receipts are scoped by the Studio instance AND the SDK run.
/// A recovered receipt from an idempotent retry repeats the same TaskId.
pub fn programs(
    records: &[Value],
    caller: &str,
    instance: u64,
    run: &Value,
) -> BTreeSet<ExactTarget> {
    host_results(records, caller, instance, run)
        .filter(|r| r["toolId"] == "anywork_run_code" && r["isError"] == false)
        .filter_map(|r| r["data"]["id"].as_str().filter(|id| !id.is_empty()))
        .map(|id| ExactTarget::Program(id.to_owned()))
        .collect()
}

pub fn host_results<'a>(
    records: &'a [Value],
    caller: &'a str,
    instance: u64,
    run: &'a Value,
) -> impl Iterator<Item = &'a Value> {
    records.iter().filter(move |r| {
        r["kind"] == "acp_host_call_result"
            && r["version"] == 4
            && r["callerAgentId"] == caller
            && r["runtimeInstance"].as_u64() == Some(instance)
            && &r["run"] == run
    })
}

/// The full owner-issued ID contains the Core owner epoch. Join against the
/// exact accepted ID (above), never against a caller-supplied task list.
pub fn program_terminal(records: &[Value], target: &ExactTarget) -> Option<&'static str> {
    let ExactTarget::Program(id) = target else {
        return None;
    };
    let mut statuses = facts(records)
        .filter(|r| r["fact"] == "programTerminalPublished" && r["taskId"] == id.as_str())
        .map(|r| r["status"].as_str());
    let status = statuses.next().flatten()?;
    if !statuses.all(|seen| seen == Some(status)) {
        return None;
    }
    match status {
        "succeeded" => Some("succeeded"),
        "cancelled" => Some("cancelled"),
        "failed" => Some("failed"),
        "timedOut" => Some("timedOut"),
        "interrupted" => Some("interrupted"),
        _ => None,
    }
}

/// A Program park needs both independent owner publication and the wake driver's
/// observation of those successful deliveries while preparing this exact park.
/// Never infer the latter from a terminal trace captured before or after admission.
pub fn program_park_terminal(
    records: &[Value],
    origin: &Value,
    targets: &BTreeSet<ExactTarget>,
    continuation: &Value,
) -> bool {
    let Some(key) = exact_park_key(records, origin, targets, "parkRegistered") else {
        return false;
    };
    targets
        .iter()
        .all(|target| program_terminal(records, target) == Some("succeeded"))
        && exact_phase(records, origin, targets, "parkTaskSettlementObserved", &key)
        && admissions(records, origin, targets, &key) == [continuation]
}

/// Each accepted run must be attached to a distinct, successful frozen report.
pub fn reports(records: &[Value], refs: &BTreeSet<String>) -> bool {
    report_pairs(records, refs).is_some()
}

fn report_pairs(records: &[Value], refs: &BTreeSet<String>) -> Option<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    for record in facts(records).filter(|r| r["fact"] == "childReportPublished") {
        let Some(report) = record["reportRef"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if record["status"] != "succeeded" {
            continue;
        }
        let Some(run_refs) = record["runRefs"].as_array() else {
            continue;
        };
        for run in run_refs
            .iter()
            .filter_map(Value::as_str)
            .filter(|r| refs.contains(*r))
        {
            if let Some(previous) = found.insert(run.to_owned(), report.to_owned())
                && previous != report
            {
                return None;
            }
        }
    }
    (found.len() == refs.len() && found.values().collect::<BTreeSet<_>>().len() == refs.len())
        .then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_stale_or_wrong_task_id_cannot_become_an_exact_target() {
        let origin = json!({"instance":9,"sequence":1});
        let task_id = "task:external:current:accepted";
        let accepted = json!({
            "kind":"acp_host_call_result","version":4,"toolId":"anywork_run_code",
            "callerAgentId":"root","runtimeInstance":7,"run":origin,"isError":false,
            "data":{"id":task_id,"reason":"detached"}
        });
        let registration = |target: &str| {
            json!({
                "kind":"acp_wait_fact","version":1,"fact":"parkRegistered",
                "origin":origin,"parkId":"p","generation":"g","targets":[target],
            })
        };
        let mut records = vec![
            accepted.clone(),
            accepted,
            registration("task:task:external:old:accepted"),
        ];
        assert!(programs(&records, "root", 9, &origin).is_empty());
        assert!(programs(&records, "root", 7, &json!({"instance":7,"sequence":1})).is_empty());
        let targets = programs(&records, "root", 7, &origin);
        assert_eq!(targets.len(), 1); // Replay is not a second accepted Program.
        assert!(registered_targets(&records, &origin, &targets).is_none());
        records[2] = registration("task:task:external:current:accepted");
        assert_eq!(
            registered_targets(&records, &origin, &targets),
            Some(targets.clone())
        );
        let target = targets.first().unwrap();
        let terminal = |id, status| {
            json!({
                "kind":"acp_wait_fact","version":1,"fact":"programTerminalPublished",
                "taskId":id,"status":status,
            })
        };
        records.push(terminal("task:external:old:accepted", "succeeded"));
        assert_eq!(program_terminal(&records, target), None);
        records.push(terminal(task_id, "cancelled"));
        assert_eq!(program_terminal(&records, target), Some("cancelled"));
        records.push(terminal(task_id, "succeeded"));
        assert_eq!(program_terminal(&records, target), None);
    }

    #[test]
    fn program_park_proves_pre_admission_settlement_without_ordering_writer_trace() {
        let origin = json!({"instance": 7, "sequence": 3});
        let continuation = json!({"instance": 7, "sequence": 4});
        let task_id = "task:external:current:program";
        let targets = BTreeSet::from([ExactTarget::Program(task_id.into())]);
        let park_fact = |fact: &str| {
            json!({
                "kind": "acp_wait_fact", "version": 1, "fact": fact,
                "parkId": "p", "generation": "g", "origin": origin,
                "targets": [format!("task:{task_id}")],
            })
        };
        let registered = park_fact("parkRegistered");
        let observed = park_fact("parkTaskSettlementObserved");
        let mut admitted = park_fact("parkAdmitted");
        admitted["continuation"] = continuation.clone();
        let terminal = json!({
            "kind": "acp_wait_fact", "version": 1, "fact": "programTerminalPublished",
            "taskId": task_id, "status": "succeeded",
        });
        let proven =
            |records: &[Value]| program_park_terminal(records, &origin, &targets, &continuation);

        // The real read has already seen the delivery in both interleavings;
        // the publisher's diagnostic may arrive on either side of admission.
        assert!(proven(&[
            registered.clone(),
            terminal.clone(),
            observed.clone(),
            admitted.clone()
        ]));
        assert!(proven(&[
            registered.clone(),
            observed.clone(),
            admitted.clone(),
            terminal.clone()
        ]));

        // An actionable wake followed by a later successful Program is not a
        // settlement-driven continuation; a terminal row alone proves no order.
        assert!(!proven(&[
            registered.clone(),
            admitted.clone(),
            terminal.clone()
        ]));
        assert!(!proven(&[
            registered.clone(),
            observed.clone(),
            admitted.clone()
        ]));

        let mut wrong_observation = observed;
        wrong_observation["generation"] = json!("previous generation");
        assert!(!proven(&[
            registered,
            wrong_observation,
            admitted,
            terminal
        ]));
    }

    #[test]
    fn program_identity_preserves_prefix_and_rejects_mismatched_park() {
        let origin = json!({"instance": 7, "sequence": 3});
        let continuation = json!({"instance": 7, "sequence": 4});
        let targets = BTreeSet::from([ExactTarget::Program("task:external:123".into())]);
        let key = ("p".to_owned(), "g".to_owned());
        let record = |fact: &str, o: Value, generation: &str, target: &str| {
            json!({
                "kind":"acp_wait_fact", "version":1, "fact":fact, "origin":o,
                "parkId":"p", "generation":generation, "targets":[target], "continuation":continuation
            })
        };
        let mut records = vec![
            record(
                "parkArmed",
                json!({"instance":8,"sequence":3}),
                "g",
                "task:task:external:123",
            ),
            record(
                "parkArmed",
                origin.clone(),
                "wrong",
                "task:task:external:123",
            ),
            record("parkArmed", origin.clone(), "g", "task:external:123"),
        ];
        assert!(!exact_phase(&records, &origin, &targets, "parkArmed", &key));
        records.push(record(
            "parkArmed",
            origin.clone(),
            "g",
            "task:task:external:123",
        ));
        assert!(exact_phase(&records, &origin, &targets, "parkArmed", &key));
        records.push(record(
            "parkAdmitted",
            origin.clone(),
            "g",
            "task:task:external:123",
        ));
        assert_eq!(
            admissions(&records, &origin, &targets, &key),
            vec![&continuation]
        );
        let wrong_type = BTreeSet::from([ExactTarget::ChildRun("task:external:123".into())]);
        assert!(!exact_phase(
            &records,
            &origin,
            &wrong_type,
            "parkArmed",
            &key
        ));
    }

    #[test]
    fn exact_identity_and_missing_fields_fail_closed() {
        let origin = json!({"instance": 7, "sequence": 3});
        let records = vec![
            json!({"kind":"acp_wait_fact","version":1,"fact":"childAccepted","callerAgentId":"root","runtimeInstance":5,"runRef":"r1"}),
            json!({"kind":"acp_wait_fact","version":1,"fact":"childAccepted","callerAgentId":"other","runtimeInstance":5,"runRef":"r2"}),
            json!({"kind":"acp_wait_fact","version":1,"fact":"parkRegistered","origin":origin,"parkId":"p","generation":"g","targets":["run:r1"]}),
            json!({"kind":"acp_wait_fact","version":1,"fact":"parkArmed","origin":origin,"parkId":"p","generation":"g","targets":["run:r1"]}),
            json!({"kind":"acp_wait_fact","version":1,"fact":"childReportPublished","runRefs":["r1"],"reportRef":"report1","status":"succeeded"}),
        ];
        assert!(accepted(&records, "root", 5, 2).is_none());
        let refs = accepted(&records, "root", 5, 1).unwrap();
        let key =
            exact_park_key(&records, &origin, &child_targets(&refs), "parkRegistered").unwrap();
        assert!(exact_phase(
            &records,
            &origin,
            &child_targets(&refs),
            "parkArmed",
            &key
        ));
        assert!(reports(&records, &refs));
        let mut replay = records.clone();
        replay.push(records[4].clone());
        assert!(reports(&replay, &refs));
        replay.push(json!({"kind":"acp_wait_fact","version":1,"fact":"childReportPublished","runRefs":["r1"],"reportRef":"other","status":"succeeded"}));
        assert!(!reports(&replay, &refs));
        assert!(accepted(&records, "root", 6, 1).is_none());
        assert!(!all_wait_exact(&records, "root", 5, &origin, &refs));
        let mut settled = records.clone();
        settled.push(json!({"kind":"acp_wait_fact","version":1,"fact":"allWaitSettled","callerAgentId":"root","runtimeInstance":5,"run":origin,"correlation":"c1","settledTargets":[{"runRef":"r1","reportRef":"report1"}]}));
        assert!(all_wait_exact(&settled, "root", 5, &origin, &refs));
        settled.last_mut().unwrap()["settledTargets"][0]["reportRef"] = json!("wrong");
        assert!(!all_wait_exact(&settled, "root", 5, &origin, &refs));
        assert!(!reports(&records[..4], &refs));
        assert!(!exact_phase(
            &records,
            &json!({"instance":7,"sequence":4}),
            &child_targets(&refs),
            "parkArmed",
            &key
        ));
    }
}
