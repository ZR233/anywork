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

pub const PROMPT: &str = "遵循当前工作流快照中的阶段、完成条件和允许的转换。通过 workflow_transition 推进阶段，最新宿主状态在压缩或恢复后继续有效。需要规划时先进入 planning；默认自主组织推进，只有必须由用户决定的事项才发起阻塞交互。阶段决定流程深度，不改变角色职责；主智能体组织工程执行与独立验收，不亲自补做。";

const STATES: &[StaticWorkflowState] = &[
    StaticWorkflowState {
        id: "triage",
        title: "需求评估",
        instructions: "核实当前用户目标、约束、已有授权与现场。小任务进入 simple 轻量委派；复杂、跨模块或需探索的任务进入 planning。复杂度只决定规划深度，不决定是否询问用户，也不取消角色分工。仅要求分析或方案时不得推定实施授权。",
        completion_criteria: &[
            "已核实任务目标、范围、授权与关键约束。",
            "已根据任务复杂度和交付类型选择 simple 或 planning。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "simple",
        title: "直接处理",
        instructions: "在用户授权范围内轻量组织交付：工程任务交给合适执行者，开发只做快速检查和必要关键逻辑验证，整体完成后交独立验收者运行相关测试，条件允许时验证实际操作。主智能体根据报告与证据判断完成，不因任务小而亲自执行或省略独立验收。发现复杂度或设计问题时保留现场并进入 planning；未决授权只暂停受影响工作。只要求分析时交付分析，不实施。",
        completion_criteria: &["已完成用户要求的交付与适用验证，或因需重新规划转入 planning。"],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "planning",
        title: "方案规划",
        instructions: "自主核实目标、现状、设计合理性与验收标准。复杂任务可用 Todo 跟踪步骤，必要时用 plan_transition(targetState=drafting, content=...) 保存或更新整体草案，不要求批准。仅当用户明确要求先批准，或存在无法在现有授权内合理决定的重大整体方案取舍时提交 awaitingConfirmation，说明必须确认的理由；若一个局部问题足以解决，仅调用 request_user_input。已有回答和明确授权不重复确认。Native 的阻塞交互分别单独通过 run_code 发起；ACP 使用宿主对应工具。无交互能力且缺少必要授权时报告阻塞，不伪造批准。只要求方案时直接交付并进入 completed，不实施。",
        completion_criteria: &[
            "目标、非目标、授权边界、关键取舍与验收标准明确；已自行解决可决定的问题。",
            "仅在确需用户决定时取得适用回答或当前方案批准；无未决必要授权即可推进，无需 Plan 为 approved。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "editing_documents",
        title: "文档整理",
        instructions: "按当前任务授权和适用方案同步受影响设计、接口、协议或配置文档。无契约变化不制造文档改动。发现设计缺口先核实，可在授权内自主调整；需重定整体方案时退回 planning，仅对超出授权或无法自主确定的重大决策询问。",
        completion_criteria: &[
            "受影响设计与契约已与当前适用方案同步，或确认无需变更。",
            "需要重新规划时保留现场、证据并暂停受影响变更。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "working",
        title: "执行实现",
        instructions: "在当前用户授权与适用方案内委派执行者实施。默认开发仅做受影响范围的快速静态／编译检查和必要关键逻辑黑箱验证，不让各成员重复完整验收。日常调整、修复和授权内设计改进无需重新确认。需要重新规划时保留现场、暂停受影响改动并退回 planning；只有改变重要目标、已确认取舍或超出授权时才询问。需要同步设计时进入 editing_documents。",
        completion_criteria: &[
            "实施和局部验证已完成，改动归属及实际版本清晰；或已保留现场并进入适用返工阶段。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "integrating",
        title: "集成验证",
        instructions: "由明确执行者完成必要整合、生成和接口适配，交付稳定版本、差异与已有检查证据，准备整体独立验收；不默认提前重复整套测试。实现缺陷退回 working，文档偏差退回 editing_documents，整体方案需调整退回 planning。授权范围内自主解决，不因阶段回退或技术调整重复确认。",
        completion_criteria: &[
            "整合和适用联调证据有效，具备整体验收条件；或已明确返工目标并保留证据。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "reviewing",
        title: "复核验收",
        instructions: "将整体稳定交付交给独立验收者，依据当前目标、约束和适用方案检查实际差异、运行改动相关测试，条件允许且有价值时实际操作相关功能并取证。存在适用 Plan 时读取最新正文；不存在不强制创建。主智能体接收版本、结果、限制和关键证据作判断，不自行执行验收。发现缺陷交执行者返修，复验失效或受影响部分，仅实质未授权改变才请求用户决定。",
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
        "目标明确、无需深入规划，按用户要求直接处理。",
    ),
    edge(
        "triage",
        "planning",
        "任务复杂、需要探索或用户要求先设计方案。",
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
        "发现复杂度、设计缺口或需重新规划的问题。",
    ),
    edge("simple", "stopped", "任务被取消或遇到阻塞无法安全继续。"),
    edge(
        "planning",
        "editing_documents",
        "适用方案与授权明确，无未决必要授权，且需同步设计/契约文档。",
    ),
    edge(
        "planning",
        "working",
        "适用方案与授权明确，无未决必要授权，可直接实施。",
    ),
    edge(
        "planning",
        "completed",
        "用户仅要求分析或方案，已完成该交付，无需业务实施。",
    ),
    edge("planning", "stopped", "任务已取消或方案无法成立。"),
    edge(
        "editing_documents",
        "working",
        "受影响设计或契约已与当前适用方案同步。",
    ),
    edge(
        "editing_documents",
        "planning",
        "设计缺口需要重新规划，已保留现场和有效证据。",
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
        "实施中需在当前授权范围内同步设计或接口文档。",
    ),
    edge(
        "working",
        "planning",
        "实施需要重新规划，已暂停受影响工作并保留现场；仅必要时询问用户。",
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
        "集成发现需调整整体方案，已保留现场；仅必要时询问用户。",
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
        "复核验收发现设计或文档偏差，退回更新。",
    ),
    edge(
        "reviewing",
        "planning",
        "复核发现需重新规划的问题；仅必要时请求用户决定。",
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
