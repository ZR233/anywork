//! Fixed acceptance scenarios from the issue. The prompt text is identical for
//! every backend and for both variants; only the variant label differs.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub id: &'static str,
    pub title: &'static str,
    /// Issue budget: three runs per scenario, one run for the park probe.
    pub repeats: usize,
    pub prompt: String,
}

fn scenario(id: &'static str, title: &'static str, repeats: usize, prompt: &str) -> Scenario {
    Scenario {
        id,
        title,
        repeats,
        prompt: format!("[[acp-live-scenario:{id}]]\n{prompt}"),
    }
}

pub fn all() -> Vec<Scenario> {
    vec![
        scenario(
            "L1",
            "quick chained task",
            3,
            "Read seed.txt in the project directory. Multiply the integer it contains by 6, \
write the product to result.txt in the same directory, read result.txt back, verify it \
and report the verified value. Use the host tools that are actually available to you.",
        ),
        scenario(
            "L2",
            "medium long task",
            3,
            "Run one host program that waits 75 seconds and then returns a fixed JSON marker \
containing the text ACPLIVE-L2-MARKER. Write the marker to marker.txt in the project \
directory and report the marker you observed. Do not start unrelated work.",
        ),
        scenario(
            "L3",
            "parallel collaboration",
            3,
            "Dispatch five independent child runs in parallel. Child i waits 10 times i \
seconds, writes its own file child-<i>.txt in the project directory and returns a unique \
report marker for child <i>. Wait until all five children have finished, then report every \
child marker together. Do not report partial results.",
        ),
        scenario(
            "L4",
            "transport hard timeout and park",
            1,
            "Dispatch one child run that waits 75 seconds and then reports a marker. Wait for \
it with an explicit park so that the current prompt ends, and report the marker once the \
continuation arrives.",
        ),
        scenario(
            "L5",
            "child failure is learned early",
            3,
            "Dispatch two child runs in parallel. The first one fails immediately with the text \
ACPLIVE-L5-FAILURE and the second one waits 30 seconds and succeeds. Report the failing \
child as soon as you learn about it, without waiting for the other child.",
        ),
    ]
}

pub fn select(ids: &[String]) -> Result<Vec<Scenario>, String> {
    let known = all();
    let mut selected = Vec::new();
    for id in ids {
        let scenario = known
            .iter()
            .find(|scenario| scenario.id.eq_ignore_ascii_case(id))
            .ok_or_else(|| format!("unknown scenario {id}"))?;
        selected.push(scenario.clone());
    }
    Ok(selected)
}
