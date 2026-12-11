//! Studio 对 Thread 领域的产品内置实现。

// 随 Studio 二进制发布的内置 Thread Mode 注册入口。
use std::sync::Arc;

use crate::instruction::InstructionCatalog;
use crate::mode::{
    ThreadModeDefinition, ThreadModeManager, ThreadModeRegistrySnapshot, ThreadModeSource,
    ThreadModeSourceId, ThreadModeSourceKind,
};
use anyhow::{Context, Result};

const BUILTIN_SOURCE_ID: &str = "studio.builtin";
/// 内置 Mode 的稳定 ID；它的常驻提示词来自已安装指令资源中的同名文档。
const BUILTIN_MODE_ID: &str = "mode.auto";

/// 内置 `mode.auto` 的完整注册输入。
///
/// 状态机、状态 ID、转换与完成条件仍是 Rust 结构化声明；常驻提示词只从已安装的指令资源读取。
pub(crate) fn builtin_registration(
    instructions: &InstructionCatalog,
) -> Result<ThreadModeDefinition> {
    let prompt = instructions.mode_body(BUILTIN_MODE_ID).ok_or_else(|| {
        anyhow::anyhow!("instruction resources have no `{BUILTIN_MODE_ID}` Mode document")
    })?;
    Ok(REGISTRATION.to_registration(prompt)?)
}

pub(crate) fn register_builtins(
    manager: &ThreadModeManager,
    instructions: &InstructionCatalog,
) -> Result<Arc<ThreadModeRegistrySnapshot>> {
    let registrations = vec![builtin_registration(instructions)?];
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

const STATES: &[StaticWorkflowState] = &[
    StaticWorkflowState {
        id: "triage",
        title: "需求评估",
        instructions: "核实目标、约束、已有授权、现场和是否涉及设计变化。边界尚不明确时按需只读调查；确认遵循既有设计的明确小任务进 simple 直接处理，涉及设计变化、需要深入探索或用户要求先看方案时进 planning。",
        completion_criteria: &[
            "已核实任务目标、范围、授权与关键约束，并明确是否涉及设计变化。",
            "已据此选择进入 simple 或 planning。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "simple",
        title: "直接处理",
        instructions: "轻量交付遵循既有设计的修复、维护或已授权操作，无需 Plan。主智能体优先亲自执行并核验明确的简单操作，直接执行更经济时不选模、不派发；仅在有实际收益时委派，按风险安排必要验收。遇到局部缺口先查证再询问用户；若发现需要调整设计或深入规划，保留现场并转入 planning。仅要求分析时只交付结论。",
        completion_criteria: &["已完成用户要求的交付与适用验证，或因需重新规划转入 planning。"],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "planning",
        title: "方案规划",
        instructions: "核实现状、原设计与验收标准。遵循既有设计的任务完成内部规划后即可推进，用 Todo 跟踪步骤，需要保存方案草案时用 plan_transition(targetState=drafting, content=...)。涉及设计变化或用户要求先看方案时，先与用户讨论思路和取舍，收敛后提交 plan_transition(targetState=awaitingConfirmation, force=false, content=...)，获批后再开始实施。局部问题先查证，仍需拍板时用 request_user_input。阻塞交互单独发起；缺少交互能力或必要授权时如实报告阻塞。仅要求分析或方案时交付后进入 completed。",
        completion_criteria: &[
            "目标、范围、关键取舍与验收标准已明确。",
            "遵循既有设计的任务已核实边界，涉及设计变化或要求先审的方案已获用户批准，必要局部问题已有答复。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "editing_documents",
        title: "文档整理",
        instructions: "在已批准范围内同步受影响的设计、接口、协议或配置文档，无契约变化时无需修改。发现需要新增设计调整或超出批准范围时，保留现场并退回 planning 沟通确认。",
        completion_criteria: &[
            "受影响文档已与当前方案同步，或确认无需更新。",
            "需要重新规划时已保留现场与证据。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "working",
        title: "执行实现",
        instructions: "在授权与既定方案内按任务收益直接实施或委派执行者，开发阶段只做受影响范围的快速静态/编译检查与必要关键逻辑验证。既有设计内的常规调整直接处理；若实施中发现必须改动设计或超出授权，暂停受影响改动并退回 planning；局部问题用询问用户工具。需要同步设计文档时进入 editing_documents。",
        completion_criteria: &[
            "实施和局部验证已完成，改动归属及实际版本清晰；或已保留现场并进入适用返工阶段。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "integrating",
        title: "集成验证",
        instructions: "主智能体核对工作树交付的实际版本与差异并审查，可收敛的缺陷打回原执行者，能力不匹配按协作合同调整分工或接管；通过后在已有授权内亲自串行 Merge 精确提交，完成必要生成与接口适配，核对整合版本及证据，准备整体验收。实现缺陷退回 working，文档偏差退回 editing_documents，涉及设计调整则暂停相关工作并退回 planning。",
        completion_criteria: &[
            "整合和适用联调证据有效，具备整体验收条件；或已明确返工目标并保留证据。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "reviewing",
        title: "复核验收",
        instructions: "对照目标、约束和适用方案核查整体稳定交付、运行相关测试，并在条件允许时实际操作取证；按风险和所需能力决定是否委派独立验收者；存在适用 Plan 时一并核对。主智能体据证据做最终判断，按协作合同安排子任务返修或接管并仅复验受影响部分；发现未经批准的设计变化时暂停相关实施并退回 planning。",
        completion_criteria: &[
            "已根据当前用户目标与适用方案完成或指导逐项审查。",
            "关键验证结果、实际完成情况与资源回收真实明确。",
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
        "目标明确、遵循既有设计，无需深入规划或先看方案，可直接处理。",
    ),
    edge(
        "triage",
        "planning",
        "涉及设计变化、需要深入探索，或用户要求先看方案。",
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
        "发现需要调整设计或深入规划，已保留现场。",
    ),
    edge("simple", "stopped", "任务被取消或遇到阻塞无法安全继续。"),
    edge(
        "planning",
        "editing_documents",
        "设计方案已获批准，需先同步设计或契约文档。",
    ),
    edge("planning", "working", "没有待决的必要授权，可以实施。"),
    edge(
        "planning",
        "completed",
        "用户仅要求分析或方案，已完成该交付，无需业务实施。",
    ),
    edge("planning", "stopped", "任务已取消或方案无法成立。"),
    edge(
        "editing_documents",
        "working",
        "受影响设计或契约文档已同步完成。",
    ),
    edge(
        "editing_documents",
        "planning",
        "发现新增设计变化或超出批准范围，需重新讨论确认。",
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
        "实施中需同步已确认范围内的设计或接口文档。",
    ),
    edge(
        "working",
        "planning",
        "实施中发现需要调整设计或超出授权，已暂停受影响工作并保留现场。",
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
        "集成发现文档与当前设计不一致，需要同步更新。",
    ),
    edge(
        "integrating",
        "planning",
        "集成发现需要调整设计或已确认决定，已暂停相关工作并保留现场。",
    ),
    edge("integrating", "stopped", "任务已取消或无法完成集成。"),
    edge(
        "reviewing",
        "completed",
        "已根据当前用户目标、明确决策及适用方案完成对照审查和必要验证。",
    ),
    edge(
        "reviewing",
        "working",
        "复核发现实现缺陷或未满足当前任务目标，退回修复并补验。",
    ),
    edge(
        "reviewing",
        "editing_documents",
        "复核发现文档与当前设计不一致，退回同步。",
    ),
    edge(
        "reviewing",
        "planning",
        "复核发现未经批准的设计变化或其他需重新规划的问题。",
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
        let instructions = crate::config::test_instructions();
        let snapshot = register_builtins(&manager, &instructions).expect("register builtins");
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
        let instructions = crate::config::test_instructions();
        let snapshot = register_builtins(&manager, &instructions).expect("register builtins");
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
