//! Fixed acceptance scenarios from the issue. The prompt text is identical for
//! every backend and for both variants; only the served schema decides which
//! protocol the backend speaks.
use super::lifecycle::Intent;

#[derive(Debug, Clone)]
pub struct Scenario {
    pub id: &'static str,
    pub title: &'static str,
    /// Issue budget: three runs per scenario, one run for the park probe.
    pub repeats: usize,
    pub prompt: String,
    /// The tokens the final answer must report.
    pub markers: &'static [&'static str],
    /// The synthetic products and their exact expected content.
    pub files: &'static [(&'static str, &'static str)],
    pub intent: Intent,
    /// The scenario only runs when it is named explicitly.
    pub opt_in: bool,
    /// The controlled wait the scenario needs, in milliseconds.
    pub sleep_ms: u64,
}

impl Scenario {
    pub fn held_program(&self) -> bool {
        matches!(self.id, "L2-PARK-REGRESSION" | "L2-PARK-CANCEL")
    }

    pub fn dependent_program(&self) -> bool {
        matches!(self.id, "L2" | "L2-PROBE") || self.held_program()
    }
}

fn scenario(
    id: &'static str,
    title: &'static str,
    repeats: usize,
    markers: &'static [&'static str],
    files: &'static [(&'static str, &'static str)],
    sleep_ms: u64,
    prompt: &str,
) -> Scenario {
    Scenario {
        id,
        title,
        repeats,
        prompt: if files.is_empty() {
            format!("[[acp-live-scenario:{id}]]\n{prompt}")
        } else {
            format!(
                "[[acp-live-scenario:{id}]]\n{prompt}\nWrite output files as exact UTF-8 text without a BOM, whitespace padding, or a trailing newline."
            )
        },
        markers,
        files,
        intent: Intent::NormalWork,
        opt_in: false,
        sleep_ms,
    }
}

pub fn all() -> Vec<Scenario> {
    vec![
        scenario(
            "L1",
            "quick chained task",
            3,
            &["42"],
            &[("result.txt", "42")],
            0,
            "Read seed.txt in the project directory. Multiply the integer it contains by 6, \
write the product to result.txt in the same directory, read result.txt back, verify it \
and report the verified value. Use the host tools that are actually available to you.",
        ),
        scenario(
            "L2",
            "medium long task",
            3,
            &["ACPLIVE-L2-MARKER"],
            &[("marker.txt", "ACPLIVE-L2-MARKER")],
            75_000,
            "Use one Host Program, normally in its default auto mode, to wait 75 seconds, then read \
.acp-live-marker-1 in the project directory, write its content to marker.txt and return the \
actual marker. Report the returned marker. Do not start unrelated work or end the logical \
task before the Host Program result is known.",
        ),
        scenario(
            "L2-PROBE",
            "medium long task probe",
            1,
            &["ACPLIVE-L2-PROBE-MARKER"],
            &[("probe-marker.txt", "ACPLIVE-L2-PROBE-MARKER")],
            330_000,
            "Use one Host Program, normally in its default auto mode, to wait 330 seconds, then read \
.acp-live-marker-1 in the project directory, write its content to probe-marker.txt and return \
the actual marker. Report the returned marker. Do not start unrelated work or end the logical \
task before the Host Program result is known.",
        ),
        {
            let mut regression = scenario(
                "L2-PARK-REGRESSION",
                "ordinary task with a held Program park",
                1,
                &["ACPLIVE-L2-PARK-MARKER"],
                &[("probe-marker.txt", "ACPLIVE-L2-PARK-MARKER")],
                330_000,
                "Use one Host Program and report its original result in probe-marker.txt.",
            );
            regression.opt_in = true;
            regression
        },
        {
            let mut cancel = scenario(
                "L2-PARK-CANCEL",
                "stop a held Program park without revival",
                1,
                &["ACPLIVE-L2-PARK-MARKER"],
                &[("probe-marker.txt", "ACPLIVE-L2-PARK-MARKER")],
                330_000,
                "Use one Host Program and report its original result in probe-marker.txt.",
            );
            cancel.intent = Intent::CancelPark;
            cancel.opt_in = true;
            cancel
        },
        scenario(
            "L3",
            "parallel collaboration",
            3,
            &[
                "ACPLIVE-L3-CHILD-1",
                "ACPLIVE-L3-CHILD-2",
                "ACPLIVE-L3-CHILD-3",
                "ACPLIVE-L3-CHILD-4",
                "ACPLIVE-L3-CHILD-5",
            ],
            &[
                ("child-1.txt", "ACPLIVE-L3-CHILD-1"),
                ("child-2.txt", "ACPLIVE-L3-CHILD-2"),
                ("child-3.txt", "ACPLIVE-L3-CHILD-3"),
                ("child-4.txt", "ACPLIVE-L3-CHILD-4"),
                ("child-5.txt", "ACPLIVE-L3-CHILD-5"),
            ],
            0,
            "Dispatch five independent child runs in parallel. Child i waits 10 times i \
seconds, writes its own file child-<i>.txt in the project directory and returns a unique \
report marker for child <i>. Wait until all five children have finished, then report every \
child marker together. Do not report partial results.",
        ),
        {
            let mut program = scenario(
                "L3-PROGRAM",
                "five Program all protocol",
                1,
                &[
                    "ACPLIVE-L3-CHILD-1",
                    "ACPLIVE-L3-CHILD-2",
                    "ACPLIVE-L3-CHILD-3",
                    "ACPLIVE-L3-CHILD-4",
                    "ACPLIVE-L3-CHILD-5",
                ],
                &[
                    ("child-1.txt", "ACPLIVE-L3-CHILD-1"),
                    ("child-2.txt", "ACPLIVE-L3-CHILD-2"),
                    ("child-3.txt", "ACPLIVE-L3-CHILD-3"),
                    ("child-4.txt", "ACPLIVE-L3-CHILD-4"),
                    ("child-5.txt", "ACPLIVE-L3-CHILD-5"),
                ],
                0,
                "Run five independent Programs and wait for all five exact task IDs.",
            );
            program.opt_in = true;
            program
        },
        {
            let mut hard = scenario(
                "L4-HARD-TIMEOUT",
                "client hard timeout recovery",
                1,
                &["ACPLIVE-HARD-TIMEOUT-MARKER"],
                &[],
                0,
                "Exercise an actual client observation timeout and recover the original Program result.",
            );
            hard.opt_in = true;
            hard
        },
        {
            let mut l4 = scenario(
                "L4",
                "transport hard timeout and park",
                1,
                &["ACPLIVE-L4-MARKER"],
                &[
                    ("child-done.txt", "ACPLIVE-L4-MARKER"),
                    ("summary.txt", "ACPLIVE-L4-MARKER"),
                ],
                75_000,
                "Dispatch one child run that waits 75 seconds and then reports a marker. Wait \
for it with an explicit park so that the current prompt ends, and report the marker once \
the continuation arrives.",
            );
            l4.intent = Intent::RequirePark;
            l4
        },
        {
            let mut l4_cancel = scenario(
                "L4-CANCEL",
                "cancelled park does not revive",
                1,
                &[],
                &[],
                75_000,
                "Dispatch one child run that waits 75 seconds and then reports a marker. Wait \
for it with an explicit park so that the current prompt ends. The operator cancels the \
session while the wait is parked; no continuation may arrive.",
            );
            l4_cancel.intent = Intent::CancelPark;
            l4_cancel
        },
        scenario(
            "L5",
            "child failure is learned early",
            3,
            &["ACPLIVE-L5-FAILURE"],
            &[("failure.txt", "ACPLIVE-L5-FAILURE")],
            0,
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
