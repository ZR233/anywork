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

pub const PROMPT: &str = "遵循当前工作流快照中的阶段、完成条件和允许的转换。通过 workflow_transition 推进阶段，最新宿主状态在压缩或恢复后继续有效。按既定设计的明确修复和维护直接推进；设计文档或设计约定需要变化时，先进入 planning 与用户讨论，再请求真实计划批准。其他局部不确定问题使用询问用户工具，批准后避免重复打扰。阶段决定流程深度，不改变角色职责；主智能体组织工程执行与独立验收，不亲自补做。";

const STATES: &[StaticWorkflowState] = &[
    StaticWorkflowState {
        id: "triage",
        title: "需求评估",
        instructions: "核实当前用户目标、约束、已有授权、现场及是否改变设计。既有接口或行为约定尚未核实时，先委派只读调查，不夹带实施授权；不能仅凭需求明确、改动小或称作修复就认定不改变设计。已有事实确认不改变项目方向和现有设计约定的明确小任务进入 simple 轻量委派；需要新增或修改设计文档、实际改变设计约定、深入调查或用户要求先看方案时进入 planning。复杂度决定规划深度，不自动要求计划审批，也不取消角色分工。仅要求分析或方案时不得推定实施授权。",
        completion_criteria: &[
            "已核实任务目标、范围、授权和关键约束，并依据现有约定判断是否改变设计；没有以尚未核实的判断提前委派实施。",
            "已根据设计变化、规划深度和用户要求选择 simple 或 planning。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "simple",
        title: "直接处理",
        instructions: "对不改变设计的确定 bug fix、维护操作和已授权 Git 拉取等轻量组织交付，无需 Plan。工程任务交给合适执行者，开发只做快速检查和必要关键逻辑验证，整体完成后交独立验收者运行相关测试，条件允许时验证实际操作。主智能体根据报告与证据判断完成，不因任务小而亲自执行或省略独立验收。局部不确定问题先查证，仍需用户决定时使用询问用户工具；发现需要改变设计或深入规划时保留现场并进入 planning，暂停依赖未决决定的工作。只要求分析时交付分析，不实施。",
        completion_criteria: &["已完成用户要求的交付与适用验证，或因需重新规划转入 planning。"],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "planning",
        title: "方案规划",
        instructions: "核实目标、现状、原设计和验收标准，区分执行既定设计与改变设计。不改变设计的任务可内部规划并直接推进，无需因复杂度提交 Plan。需要新增或修改 design 等设计文档，或实际改变方向、架构、接口及行为约定时，先与用户讨论整体思路和关键取舍，方向收敛后通过 plan_transition(targetState=awaitingConfirmation, force=false, content=...) 请求计划同意并等待真实批准；用户明确要求先看方案时也须确认。批准前不得实施相关变化或委派抢先实施，不能靠不改文档规避设计确认。局部不确定问题先查证，仍需用户决定时使用 request_user_input；局部答复不替代必要的整体计划批准。drafting 仅保存草案，文字请确认或待决状态不是批准。已批准范围内继续执行，不重复询问。Native 每次阻塞交互单独通过 run_code 发起，ACP 使用宿主对应工具；无必要交互能力或授权时报告阻塞。用户仅要求分析或方案时交付并进入 completed，不推定实施授权。",
        completion_criteria: &[
            "目标、非目标、授权边界和验收标准明确；涉及设计变化时已与用户讨论整体思路和关键取舍。",
            "需确认的设计变化或用户要求先看的方案已获真实批准；不需 Plan 的任务已核实不改变设计，必要局部问题已有答复。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "editing_documents",
        title: "文档整理",
        instructions: "在已批准设计范围内同步受影响设计、接口、协议或配置文档，不为同步已批准内容重复审批。无契约变化不制造文档改动。发现新增设计变化、改变已确认的重要决定或超出批准范围时，保留现场并暂停相关写入，退回 planning 先讨论再请求新增决定。",
        completion_criteria: &[
            "受影响设计与契约已与当前已批准方案同步，或确认无需变更；无新增待批设计变化。",
            "需要重新规划时保留现场、证据并暂停受影响变更。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "working",
        title: "执行实现",
        instructions: "在当前用户授权与适用方案内委派执行者实施。默认开发仅做受影响范围的快速静态／编译检查和必要关键逻辑黑箱验证，不让各成员重复完整验收。既定设计内的技术选择、日常调整和常规修复不重复确认。发现修复必须改变设计、出现新增设计变化或超出授权时，保留现场、暂停相关实施并退回 planning；局部不确定问题使用询问用户工具。仅同步已批准设计文档时进入 editing_documents。",
        completion_criteria: &[
            "实施和局部验证已完成，改动归属及实际版本清晰；或已保留现场并进入适用返工阶段。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "integrating",
        title: "集成验证",
        instructions: "由明确执行者完成必要整合、生成和接口适配，交付稳定版本、差异与已有检查证据，准备整体独立验收；不默认提前重复整套测试。既定设计内的实现缺陷退回 working，文档与已批准设计的偏差退回 editing_documents；新增设计变化或需改变已确认的重要决定时，暂停相关工作并退回 planning。不要因阶段回退或既定设计内的技术调整重复确认。",
        completion_criteria: &[
            "整合和适用联调证据有效，具备整体验收条件；或已明确返工目标并保留证据。",
        ],
        kind: WorkflowStateKind::Atomic,
    },
    StaticWorkflowState {
        id: "reviewing",
        title: "复核验收",
        instructions: "将整体稳定交付交给独立验收者，依据当前目标、约束和适用方案检查实际差异、运行改动相关测试，条件允许且有价值时实际操作相关功能并取证。存在适用 Plan 时读取最新正文，并核对设计变化所需的真实批准；不为不改变设计的明确任务补造 Plan。主智能体接收版本、结果、限制和关键证据作判断，不自行执行验收。实现缺陷交执行者返修，仅复验失效或受影响部分；新增设计变化或缺少必要批准时暂停相关实施并退回 planning。",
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
        "目标明确且不改变设计，无需深入规划或用户先看方案，按授权直接处理。",
    ),
    edge(
        "triage",
        "planning",
        "涉及设计文档或设计约定变化、需要深入探索，或用户要求先看方案。",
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
        "发现需要改变设计或深入规划的问题，已保留现场并暂停依赖未决决定的工作。",
    ),
    edge("simple", "stopped", "任务被取消或遇到阻塞无法安全继续。"),
    edge(
        "planning",
        "editing_documents",
        "适用设计方案已获真实批准，需在批准范围内同步设计/契约文档。",
    ),
    edge(
        "planning",
        "working",
        "任务不改变设计且无未决必要授权，或适用设计方案已获真实批准，可实施。",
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
        "受影响设计或契约已与当前已批准方案同步，无新增待批设计变化。",
    ),
    edge(
        "editing_documents",
        "planning",
        "发现新增设计变化或超出批准范围的问题，需讨论确认；已保留现场和有效证据。",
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
        "实施中需在已批准设计范围内同步设计或接口文档，不涉及新增设计变化。",
    ),
    edge(
        "working",
        "planning",
        "实施发现新增设计变化、改变已确认的重要决定或超出授权，已暂停受影响工作并保留现场。",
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
        "集成核对发现文档与已批准设计不一致，需要同步更新，不涉及新增设计变化。",
    ),
    edge(
        "integrating",
        "planning",
        "集成发现新增设计变化或需调整已确认的重要决定，已暂停相关工作并保留现场。",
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
        "复核发现文档与已批准设计不一致，退回同步；新增设计变化应进入 planning。",
    ),
    edge(
        "reviewing",
        "planning",
        "复核发现新增设计变化、缺少必要计划批准或其他需重新规划的问题，暂停相关实施。",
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
