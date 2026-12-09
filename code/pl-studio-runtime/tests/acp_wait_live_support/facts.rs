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
    let refs: BTreeSet<_> = facts(records)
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
        .collect();
    (refs.len() == expected).then_some(refs)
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

/// A park is tied to the SDK origin and precisely the accepted target set.
pub fn park_key(
    records: &[Value],
    origin: &Value,
    refs: &BTreeSet<String>,
    phase: &str,
) -> Option<(Value, Value)> {
    let targets: BTreeSet<_> = refs.iter().map(|r| format!("run:{r}")).collect();
    facts(records)
        .filter(|r| r["fact"] == phase && &r["origin"] == origin)
        .find_map(|r| {
            let actual: BTreeSet<_> = r["targets"]
                .as_array()?
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<_>>()?;
            let id = r.get("parkId")?;
            let generation = r.get("generation")?;
            (actual == targets && !id.is_null() && !generation.is_null())
                .then(|| (id.clone(), generation.clone()))
        })
}

pub fn phase(
    records: &[Value],
    origin: &Value,
    refs: &BTreeSet<String>,
    phase: &str,
    key: &(Value, Value),
) -> bool {
    park_key(records, origin, refs, phase).as_ref() == Some(key)
}

pub fn admitted(
    records: &[Value],
    origin: &Value,
    refs: &BTreeSet<String>,
    key: &(Value, Value),
    continuation: Option<&Value>,
) -> bool {
    let Some(continuation) = continuation else {
        return false;
    };
    facts(records).any(|r| {
        r["fact"] == "parkAdmitted"
            && &r["origin"] == origin
            && r.get("parkId") == Some(&key.0)
            && r.get("generation") == Some(&key.1)
            && r.get("continuation") == Some(continuation)
            && r["targets"].as_array().is_some_and(|targets| {
                let actual: Option<BTreeSet<_>> = targets
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned))
                    .collect();
                actual == Some(refs.iter().map(|r| format!("run:{r}")).collect())
            })
    })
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
            if let Some(previous) = found.insert(run.to_owned(), report.to_owned()) {
                if previous != report {
                    return None;
                }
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
        let key = park_key(&records, &origin, &refs, "parkRegistered").unwrap();
        assert!(phase(&records, &origin, &refs, "parkArmed", &key));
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
        assert!(!phase(
            &records,
            &json!({"instance":7,"sequence":4}),
            &refs,
            "parkArmed",
            &key
        ));
    }
}
