//! Studio 对 Thread 领域的产品内置实现。

// 随 Studio 二进制发布的内置 Thread Mode 注册入口。
use std::sync::Arc;

use crate::mode::{
    ThreadModeManager, ThreadModeRegistrySnapshot, ThreadModeSource, ThreadModeSourceId,
    ThreadModeSourceKind,
};
use anyhow::{Context, Result};

const BUILTIN_SOURCE_ID: &str = "studio.builtin";

pub(crate) fn register_builtins(
    manager: &ThreadModeManager,
) -> Result<Arc<ThreadModeRegistrySnapshot>> {
    let registrations = [REGISTRATION]
        .into_iter()
        .map(|registration| registration.to_registration())
        .collect::<Result<Vec<_>, _>>()?;
    manager
        .replace_source(
            ThreadModeSource {
                id: ThreadModeSourceId::new(BUILTIN_SOURCE_ID)?,
                kind: ThreadModeSourceKind::Builtin,
            },
            registrations,
        )
        .context("failed to register built-in Thread Modes")
}

use crate::mode::{
    StaticThreadModeRegistration, StaticWorkflowDefinition, StaticWorkflowState,
    StaticWorkflowTransition,
};
use crate::workflow_tool::WorkflowStateKind;

pub const PROMPT: &str = "遵循当前工作流快照中的阶段、完成条件和允许的转换。通过 workflow_transition 推进阶段，最新宿主状态在压缩或恢复后继续有效。需要规划时先进入 planning，再提问或提交计划。";

const STATES: &[StaticWorkflowState] = &[
    StaticWorkflowState {
        id: "triage",
        title: "需求评估",
        instructions: "核对任务范围和既有设计。明确的小任务进入 simple；跨模块、多阶段、高风险、要求先讨论或存在设计冲突时先进入 planning，再进行需要用户回答的交互。",
        completion_criteria: &[
            "已完成最小必要核实，明确复杂度结论及是否存在与既有设计的冲突。",
            "已根据复杂度、用户规划要求与设计一致性选择 `simple` 或 `planning`。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "simple",
        title: "直接处理",
        instructions: "直接检查、实施并做必要验证。执行中若发现复杂度、影响范围或风险超出预期，用户要求先出计划，或实现方法/用户要求与项目已有设计或契约冲突，立刻停止受影响修改、保留现场并通过 `simple -> planning` 升级规划；已完成交付且有充分验证事实时通过 `simple -> completed` 结束。",
        completion_criteria: &[
            "简单交付：需求已完成并经必要核验，或已因复杂度/设计冲突/用户要求转入 `planning`。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "planning",
        title: "方案规划",
        instructions: "核实目标与现状。存在影响方向的冲突时用 request_user_input 说明取舍并取得决定。用通俗语言写清目标、做法和验收方式，通过 plan_transition 提交计划。交互模式下等待批准。Native 的计划确认和普通提问分别单独通过 run_code 发起，设置 wakeIntervalMs: -1 并省略 timeoutMs；ACP 使用宿主发现的 anywork_plan_transition 和 anywork_request_user_input。非交互或用户明确免确认时继续已授权工作。",
        completion_criteria: &[
            "目标、非目标、边界与验收标准清晰有据；若有设计冲突或未决取舍，已先通过 `request_user_input` 询问明确。",
            "已用 `plan_transition` 提交清楚可核验的计划且宿主 Plan 为 `approved`（非交互或显式免确认除外）。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "editing_documents",
        title: "文档整理",
        instructions: "按已批准计划同步受影响的设计、接口、协议或配置文档，使设计与计划一致；无契约变化时确认适用性即可，不制造冗余改动，随后推进至 `working`。若梳理文档时发现方案缺口或与既有设计产生新冲突，暂停改写、保留现场并退回 `planning`，先询问用户再重新出计划确认。",
        completion_criteria: &[
            "前向推进：受影响设计与契约文档已与批准计划同步，或已确认无需变更。",
            "冲突返工：已暂停受影响文档改写并保留现场，退回 `planning` 重新询问与规划。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "working",
        title: "执行实现",
        instructions: "严格按已批准计划与既定设计直接实施或协调子智能体完成修改与局部自测。执行期间若发现实现方法与已有设计、契约或已批准计划存在冲突，禁止以代码暗中覆盖设计或擅改方案——立即暂停受影响改动、保留现场与仍有效证据，沿 `working -> planning` 退回规划，先询问用户裁定再重新出计划；若仅需同步既有批准方案内的设计文档，沿 `working -> editing_documents` 处理。",
        completion_criteria: &[
            "前向推进：计划内实现与局部验证已完成，改动归属与实际版本清晰。",
            "设计冲突/返工：受影响实施已暂停并保留现场与有效证据，准备退回 `planning`（询问并重出计划）或 `editing_documents`。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "integrating",
        title: "集成验证",
        instructions: "核对多方修改、构建/生成产物、跨层依赖与联调验证结果；区分可复用有效证据与待补验证，不机械重跑已证明项。实现缺陷回退 `working`；既定方案内文档偏差回退 `editing_documents`；若集成暴露实现方法与已有设计冲突或需调整总体方案，暂停受影响整合、保留现场并退回 `planning`，先询问用户再重新出计划。",
        completion_criteria: &[
            "前向推进：各部分改动已整合且必要联调证据有效，具备整体验收条件。",
            "冲突/返工：受影响整合已暂停并保留现场，明确退回目标及原因。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "reviewing",
        title: "复核验收",
        instructions: "先读最新 Plan 正文，投影缺失时使用 plan_current。按计划的取舍和验收标准逐项核对真实版本、差异和运行结果。委派审查时交付同一份计划、审查范围和判据。确认适用的子代理评价和资源回收后完成交付。",
        completion_criteria: &[
            "已读取最新 Plan（`studio.plan.document` / `pl.plan` / `plan_current`）并据此完成或指导 `reviewer` 完成逐项对照审查。",
            "逐项满足 Plan 与用户目标，关键门禁与验证均有真实结果，适用评价及资源/进程回收已完成。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "completed",
        title: "已完成",
        instructions: "",
        completion_criteria: &[],
        kind: WorkflowStateKind::Final,
    },
    StaticWorkflowState {
        id: "stopped",
        title: "已停止",
        instructions: "",
        completion_criteria: &[],
        kind: WorkflowStateKind::Final,
    },
];

const TRANSITIONS: &[StaticWorkflowTransition] = &[
    edge(
        "triage",
        "simple",
        "任务范围小、目标清晰、与既有设计无冲突且用户未要求先出计划，适合直接处理。",
    ),
    edge(
        "triage",
        "planning",
        "任务涉及跨模块设计/重构/高风险，或用户要求先出计划，或需求与已有设计存在冲突。",
    ),
    edge(
        "triage",
        "stopped",
        "任务已取消或缺少必要授权/前提无法继续。",
    ),
    edge(
        "simple",
        "completed",
        "直接处理与必要验证已完成，可以向用户交付结果。",
    ),
    edge(
        "simple",
        "planning",
        "执行中发现复杂度/风险超预期、用户要求出计划，或需求/实现方法与已有设计冲突，需询问并出计划。",
    ),
    edge("simple", "stopped", "任务被取消或遇到阻塞无法安全继续。"),
    edge(
        "planning",
        "editing_documents",
        "方案与设计冲突已明确，已通过 `plan_transition` 提交 ELI5 计划且宿主 Plan 为 `approved`（非交互或显式免确认除外），需先同步设计/契约文档。",
    ),
    edge(
        "planning",
        "working",
        "方案与设计冲突已明确，已通过 `plan_transition` 提交 ELI5 计划且宿主 Plan 为 `approved`（非交互或显式免确认除外），无需前置改文档可直接实现。",
    ),
    edge("planning", "stopped", "任务已取消或方案无法成立。"),
    edge(
        "editing_documents",
        "working",
        "受影响设计或契约文档已与批准计划同步，可进入代码与功能实现。",
    ),
    edge(
        "editing_documents",
        "planning",
        "梳理文档时发现方案缺口或与既有设计冲突，已暂停改写并回规划询问用户重出计划。",
    ),
    edge(
        "editing_documents",
        "stopped",
        "任务已取消或设计无法达成一致。",
    ),
    edge(
        "working",
        "integrating",
        "核心实现完成，需跨模块整合、代码生成或联合验证。",
    ),
    edge(
        "working",
        "reviewing",
        "实现范围集中、无需额外集成步骤，可直接进入复核验收。",
    ),
    edge(
        "working",
        "editing_documents",
        "实施过程中发现需在既定批准方案内同步修订设计或接口文档。",
    ),
    edge(
        "working",
        "planning",
        "实施时发现实现方法与已有设计冲突或需重整总体方案，已暂停受影响改动保现场，回规划询问并重出计划。",
    ),
    edge("working", "stopped", "任务已取消或无法继续实现。"),
    edge(
        "integrating",
        "reviewing",
        "集成与跨模块联调通过，具备最终复核验收条件。",
    ),
    edge(
        "integrating",
        "working",
        "集成核对发现实现缺陷，需要退回修改。",
    ),
    edge(
        "integrating",
        "editing_documents",
        "集成核对发现设计或契约文档偏差，需要同步更新。",
    ),
    edge(
        "integrating",
        "planning",
        "集成核对暴露与既有设计冲突或需调整总体方案，已暂停受影响整合保现场，回规划询问并重出计划。",
    ),
    edge("integrating", "stopped", "任务已取消或无法完成集成。"),
    edge(
        "reviewing",
        "completed",
        "已读取最新 Plan 并据此完成对照审查，目标、设计一致性与真实门禁验证无误，适用评价及资源回收已完成。",
    ),
    edge(
        "reviewing",
        "working",
        "复核验收发现实现未满足 Plan 或存在缺陷，退回修复并补验。",
    ),
    edge(
        "reviewing",
        "editing_documents",
        "复核验收发现设计或文档偏差，退回更新。",
    ),
    edge(
        "reviewing",
        "planning",
        "复核验收发现与既有设计冲突或根本方案缺陷，退回规划询问用户并重出计划。",
    ),
    edge("reviewing", "stopped", "任务已取消或无法通过验收。"),
];

const fn edge(
    source_state_id: &'static str,
    target_state_id: &'static str,
    guard: &'static str,
) -> StaticWorkflowTransition {
    StaticWorkflowTransition {
        source_state_id,
        target_state_id,
        guard,
    }
}

const WORKFLOW: StaticWorkflowDefinition = StaticWorkflowDefinition {
    title: "自动",
    goal: "评估任务复杂度并自动选择直接处理（必要时无缝升级规划）或完整任务工程流程，确保可靠交付。",
    initial_state_id: "triage",
    states: STATES,
    transitions: TRANSITIONS,
};

pub(crate) const REGISTRATION: StaticThreadModeRegistration = StaticThreadModeRegistration {
    id: "mode.auto",
    display_name: "自动",
    description: "根据需求复杂度自动选择直接处理或完整规划验证流程，并支持简单处理中途升级规划",
    order: 10,
    prompt: PROMPT,
    workflow: Some(WORKFLOW),
};

#[cfg(test)]
mod tests {
    use crate::mode::{ThreadModeId, ThreadModeManager};
    use crate::studio::thread::register_builtins;
    use crate::workflow_tool::machine::{
        CompletionInput, TransitionInput, WorkflowMachine, WorkflowOperation,
    };
    use crate::workflow_tool::{WorkflowSessionState, new_run};

    #[test]
    fn only_mode_auto_is_registered_as_builtin() {
        let manager = ThreadModeManager::default();
        let snapshot = register_builtins(&manager).expect("register builtins");
        let ids: Vec<_> = snapshot
            .catalog()
            .modes
            .iter()
            .map(|item| item.id.as_str().to_owned())
            .collect();
        assert_eq!(ids, vec!["mode.auto"]);
    }

    #[test]
    fn auto_workflow_supports_simple_and_escalation_to_planning() {
        let manager = ThreadModeManager::default();
        let snapshot = register_builtins(&manager).expect("register builtins");
        let mode = snapshot.mode(&ThreadModeId::auto()).unwrap().clone();
        let binding = mode.workflow_binding().unwrap();

        let make_machine = || {
            let run = new_run(&binding, None, "auto-seed", 1);
            WorkflowMachine::new(
                binding.clone(),
                WorkflowSessionState {
                    revision: 1,
                    current_run: Some(run),
                    archived_runs: Vec::new(),
                    archived_run_count: 0,
                    archived_run_digest: String::new(),
                    operation_receipts: Vec::new(),
                },
            )
        };
        let step = |machine: &mut WorkflowMachine, from: &str, to: &str, idx: usize| {
            let state = machine.state();
            let run = state.current_run.as_ref().unwrap();
            let res = machine
                .apply_transition(
                    TransitionInput {
                        expected_run_id: run.run_id.clone(),
                        expected_revision: state.revision,
                        expected_state_id: from.into(),
                        target_state_id: to.into(),
                        force: false,
                        completion: CompletionInput {
                            reason: format!("{from} -> {to}"),
                            summary: "ok".into(),
                            evidence: vec!["verified".into()],
                        },
                    },
                    &WorkflowOperation {
                        turn_id: "t".into(),
                        call_id: format!("c{idx}"),
                    },
                    format!("h{idx}"),
                    2,
                )
                .unwrap();
            assert!(res.accepted(), "expected {from} -> {to} to succeed");
        };

        // Path A: triage -> simple -> completed
        let mut simple_machine = make_machine();
        step(&mut simple_machine, "triage", "simple", 1);
        step(&mut simple_machine, "simple", "completed", 2);
        assert_eq!(
            simple_machine
                .state()
                .current_run
                .as_ref()
                .unwrap()
                .current_state_id,
            "completed"
        );

        // Path B: triage -> simple -> planning -> editing_documents -> working -> integrating -> reviewing -> completed
        let mut escalated_machine = make_machine();
        step(&mut escalated_machine, "triage", "simple", 1);
        step(&mut escalated_machine, "simple", "planning", 2);
        step(&mut escalated_machine, "planning", "editing_documents", 3);
        step(&mut escalated_machine, "editing_documents", "working", 4);
        step(&mut escalated_machine, "working", "integrating", 5);
        step(&mut escalated_machine, "integrating", "reviewing", 6);
        step(&mut escalated_machine, "reviewing", "completed", 7);
        assert_eq!(
            escalated_machine
                .state()
                .current_run
                .as_ref()
                .unwrap()
                .current_state_id,
            "completed"
        );
    }
}
