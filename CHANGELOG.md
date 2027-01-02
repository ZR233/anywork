# Changelog

anywork release notes are generated from Conventional Commits by Release Please.

以下已发布记录保留当时的名称与行为，不作为当前工程规范；当前架构演进规则见
[AGENTS.md](AGENTS.md)，数据迁移契约及实现缺口见[存储设计](design/17-studio-storage.md)。

## Unreleased

### Fixes

- 设置的调用记录展示可验证的 AGY 报告模型，并支持按该字段筛选。

- 修复 ACP 状态栏费用归属，并在会话费用中合计已知的 Native 和 ACP 金额。

- 原生和 ACP 调用共用有界统计队列，智能体各自收到提交进度和写入缺口。ACP 接管远端会话时按币种建立累计费用基线。设置的调用记录可按来源、证据、账号及智能体筛选，并展示 AGY 核实的内部调用次数。

### BREAKING CHANGES

- 调用统计改为以智能体（Agent）为最小统计、查询与订阅单位：`calls.sqlite` 升至 schema 13，`api_call_ledger` 重建为 Native 与 ACP 共用的终态账本（主键 `(kind, inference_id)`），账本、累计摘要与性能样本增加 `session_id`/`agent_id` 身份列，新增对端累计费用状态 `acp_cost_state`；旧记录的身份只由目录的明确映射回填，无法判定者保持未知，不重算历史费用、不提升旧估算为实测。Runtime 内唯一 `StatisticsService` 经绑定执行实例的 `StatisticsSink` 统一受理 Native 回执、ACP 协议事实与 AGY 实测，提供按 Agent 的快照、费用与 keyset 历史查询及 latest-value 订阅；Native 与 ACP 界面只消费 Agent 快照，不再各自差分速度或累计费用。`pl-acp` 新增 `OnStatisticsObservation` 统计 hook；旧 ACP 独立吞吐累计与性能直写入口删除，AGY 实测改为同一账本记录的成组补全。Client 新增 `AgentStatisticsRepository` 读模型（同 key 共享 feed、`ownerEpoch`+`revision`、`Deleted`）。详见 [#687](https://github.com/ZR233/anywork/issues/687)、[统计观察契约](design/18-studio-state.md#1822-统计观察与不可变读取) 与[存储契约](design/17-studio-storage.md)。
- Native 完成历史改为按真实完成发布序号排列，移除持久工作组、组成员表、展示顺序和组头 Update。主列表按不可变连续段索引读取代表，由 Flutter 显示“工作记录 · N 项”并按需展开；不再等待整组或将迟到结果插回旧组。FRB/HTTP/SDK 同版切换至 `completedHistoryVersion=1`，旧协议明确拒绝。schema17→18 在原事务中保全完成记录及内容原字节、回填两列索引并移除纯展示表；可靠执行、保存、恢复和 ACP 外部边界不变。详见 [#311](https://github.com/ZR233/anywork/issues/311) 与[完成历史契约](design/26-timeline-content.md)。
- 用户输入与公开外部收件在首次可靠接纳时即成为不可变完成记录，后续消费/恢复不重复发布；旧会话中仅保存在执行历史的材料不猜测回填完成顺序。Plan/交互资源引用改随原 State 的必填 `businessRefs` 与专用变化通知交付，Thread State schema 升至17；删除 `ChatBatch.current` 及旧展示投影 DTO，调用方使用原内容范围/集合查询，不从历史回放重建可操作业务状态。
- 工具作者接口迁至独立 `pl-agent-tool`；移除 `pl_core::tool::opaque::Tool`、旧工具声明构造器及重复参数 helper。普通 JSON 作者改用可选 typed/宏与 `pl_tool::binding`，raw/dynamic 工具直接实现新消费契约。注册先准备身份和声明，再附着 `RuntimeTool`；控制权限仍显式配置在注册值上。现有模型 wire、会话历史与用户数据格式保持。升级示例见 [工具接口说明](code/pl-agent-tool/README.md)。

## [6.131.0](https://github.com/ZR233/anywork/compare/v6.130.0...v6.131.0) (2027-01-02)


### Bug Fixes

* **studio:** 优先展示待确认计划并统一主子智能体进展提示 ([#1065](https://github.com/ZR233/anywork/issues/1065)) ([542be37](https://github.com/ZR233/anywork/commit/542be375fc58685a54d313dd5c5a092d5138ef00))

## [6.130.0](https://github.com/ZR233/anywork/compare/v6.129.0...v6.130.0) (2027-01-02)


### Features

* **studio:** 增加语音输入、朗读、交互提示音与会话亮屏 ([#1064](https://github.com/ZR233/anywork/issues/1064)) ([ce85299](https://github.com/ZR233/anywork/commit/ce85299cc5d572f048a08234b88c1c5e128e5359))


### Bug Fixes

* **model:** 统一官方 OpenAI 与 ChatGPT 订阅的 Responses 传输和恢复 ([#1062](https://github.com/ZR233/anywork/issues/1062)) ([a9ffdf6](https://github.com/ZR233/anywork/commit/a9ffdf6f24c4e2458a1aff06530177ec7f88e5ff))

## [6.129.0](https://github.com/ZR233/anywork/compare/v6.128.0...v6.129.0) (2027-01-01)


### Bug Fixes

* **studio:** 修复切换传输后重试同号导致历史保存失败 ([#1060](https://github.com/ZR233/anywork/issues/1060)) ([8913fec](https://github.com/ZR233/anywork/commit/8913fec1fc3f55e6652178c3be2c27a8e6b3c664))
* **studio:** 统一账号展示名与重名校验，修复统计缺名和指标截断 ([#1059](https://github.com/ZR233/anywork/issues/1059)) ([ac2a373](https://github.com/ZR233/anywork/commit/ac2a373afc03dcb3f211bb49e5c20a71a224e776))

## [6.128.0](https://github.com/ZR233/anywork/compare/v6.127.0...v6.128.0) (2027-01-01)


### ⚠ BREAKING CHANGES

* **studio:** Rust 调用方把 WaitInput { delay_ms, reason } 改为 WaitInput::Timer { delay_ms, reason }，事件等待使用 WaitInput::Event {}。 Native 定时工具原有 JSON 调用格式不变。
* **studio:** 移除 ACP 词元估算并实时展示 AGY 日志实测速度 ([#1058](https://github.com/ZR233/anywork/issues/1058))
* **studio:** 普通关闭也会移除干净但尚未合入的工作树。调用方须先合入或保全成果；未合入的 detached 提交可能失去最后一个引用，Git 状态未报告的文件可能随目录删除。同步移除专用 Contains 请求与祖先查询接口。

### Bug Fixes

* **studio:** 修复子模块未初始化时子智能体工作树关闭失败 ([#1055](https://github.com/ZR233/anywork/issues/1055)) ([1152a4c](https://github.com/ZR233/anywork/commit/1152a4c508c118c1fd5202c809dfcbe421c52f9e))
* **studio:** 移除 ACP 词元估算并实时展示 AGY 日志实测速度 ([#1058](https://github.com/ZR233/anywork/issues/1058)) ([c12a4d8](https://github.com/ZR233/anywork/commit/c12a4d84c7419019ff6bb12822b0de47629020e3))
* **studio:** 让模型显式交回等待权，避免后台等待空转和重复耗尽提示 ([#1057](https://github.com/ZR233/anywork/issues/1057)) ([4be55a4](https://github.com/ZR233/anywork/commit/4be55a44d61df326dac5269512feffe5b365ca61))

## [6.127.0](https://github.com/ZR233/anywork/compare/v6.126.0...v6.127.0) (2027-01-01)


### Bug Fixes

* **model:** 对齐 Responses 续接和长会话压缩，保留跨模型恢复能力 ([#1053](https://github.com/ZR233/anywork/issues/1053)) ([0c12d09](https://github.com/ZR233/anywork/commit/0c12d090f216a5816871f1d587fabb69e59bc14d))

## [6.126.0](https://github.com/ZR233/anywork/compare/v6.125.0...v6.126.0) (2027-01-01)


### ⚠ BREAKING CHANGES

* **model:** ModelContextRecovery::new 与 consume 改用 ModelRecoveryRetryState 携带完整重试额度状态；仓内调用方已同步迁移。

### Features

* **studio:** 加高账号卡片并直达完整详情 ([#1047](https://github.com/ZR233/anywork/issues/1047)) ([455de8f](https://github.com/ZR233/anywork/commit/455de8fd6d8a36b03de82d3f2713680c10eb18d8))


### Bug Fixes

* **model:** 修复连接轮换、等待超时、异常推理回放与跨模型压缩恢复 ([#1051](https://github.com/ZR233/anywork/issues/1051)) ([add34f1](https://github.com/ZR233/anywork/commit/add34f1f32f406cd411c66bc429a9b716055d32f))
* **studio:** 修复 Windows 时间线打开和定位长路径文件失败 ([#1049](https://github.com/ZR233/anywork/issues/1049)) ([e908855](https://github.com/ZR233/anywork/commit/e9088550aa79766cad2308e2768afd1390f50c8c))
* **studio:** 统一 ACP 与 Native 实时栏，消除工具间隙的时间线跳动 ([#1048](https://github.com/ZR233/anywork/issues/1048)) ([324b10e](https://github.com/ZR233/anywork/commit/324b10eeec5f7e39f8cc3cbb23200f33386e2df1))


### Refactoring

* **studio:** 统一本地路径契约与 Windows 路径处理 ([#1052](https://github.com/ZR233/anywork/issues/1052)) ([5cfe424](https://github.com/ZR233/anywork/commit/5cfe4249ad4550e4ae793ad8696b7611c9598b2e))

## [6.125.0](https://github.com/ZR233/anywork/compare/v6.124.0...v6.125.0) (2026-12-31)


### ⚠ BREAKING CHANGES

* **model:** Rust 调用方将 protocol::chatgpt::restrict_inputs 替换为 bind_model，统一绑定订阅模型的输入、工具和传输能力。用户无需迁移账号；如需固定 HTTP，沿用 connection = "http"。

### Features

* **model:** 支持 ChatGPT 订阅 WebSocket 增量续接与安全回退 ([#1045](https://github.com/ZR233/anywork/issues/1045)) ([85cf7c8](https://github.com/ZR233/anywork/commit/85cf7c86a746f85e26e0daf3fb4e52bb65966264))
* **studio:** 支持 ACP 重启重试和 ChatGPT 登录检查，重整账号详情操作 ([#1043](https://github.com/ZR233/anywork/issues/1043)) ([69c58da](https://github.com/ZR233/anywork/commit/69c58dad6dce9660aeb20935f7b09c73425e9004))


### Bug Fixes

* **studio:** 本地化 ACP 连接失败原因并澄清 ChatGPT 关联状态 ([#1046](https://github.com/ZR233/anywork/issues/1046)) ([60b627c](https://github.com/ZR233/anywork/commit/60b627c1b21cd98a9c1e543eddd019c11574afcf))

## [6.124.0](https://github.com/ZR233/anywork/compare/v6.123.0...v6.124.0) (2026-12-30)


### ⚠ BREAKING CHANGES

* **studio:** 自动派发不再使用 automatic-acp:* 角色或公开 binding。固定模式首轮选项使用 sessionOptions。close_agent 默认不评价，不再接受 skipEvaluation。

### Refactoring

* **studio:** 统一智能体角色派发与成员操作契约 ([#1041](https://github.com/ZR233/anywork/issues/1041)) ([153f358](https://github.com/ZR233/anywork/commit/153f35818d5de04f012fb374fa090847b711bd08))

## [6.123.0](https://github.com/ZR233/anywork/compare/v6.122.0...v6.123.0) (2026-12-29)


### Bug Fixes

* **release:** 等待同一构建镜像发布并精简重复校验 ([#1035](https://github.com/ZR233/anywork/issues/1035)) ([0dd1155](https://github.com/ZR233/anywork/commit/0dd11557fdc4bb2c2ead1b0be8a309f75afd0f68))
* **studio:** 修复 Windows 下 SSH 会话长路径附件的副本创建与定位 ([#1040](https://github.com/ZR233/anywork/issues/1040)) ([d7d4f56](https://github.com/ZR233/anywork/commit/d7d4f56327deeb8646fd717bd4c57843a7f7ef1f))
* **studio:** 修复 Windows 打开 SSH 展示文件失败并取消传输固定配额 ([#1038](https://github.com/ZR233/anywork/issues/1038)) ([92ed50f](https://github.com/ZR233/anywork/commit/92ed50fd54feda595e8365c01ba0d11fe04f5287))


### Refactoring

* **studio:** 统一普通与 ACP 会话的宿主工具展示 ([#1039](https://github.com/ZR233/anywork/issues/1039)) ([6915316](https://github.com/ZR233/anywork/commit/69153161ccd6f6469c45dd56f23de0fd95b7c8fa))

## [6.122.0](https://github.com/ZR233/anywork/compare/v6.121.0...v6.122.0) (2026-12-29)


### Features

* **skill:** 支持冻结目录绑定并统一正文激活凭据 ([#1024](https://github.com/ZR233/anywork/issues/1024)) ([890745f](https://github.com/ZR233/anywork/commit/890745f1f6afcf9a8e1ee581e59f16bae5ab064a))
* **studio:** 支持渐进式技能加载并默认遵循 Stepdown Rule ([#1033](https://github.com/ZR233/anywork/issues/1033)) ([5bfe8f4](https://github.com/ZR233/anywork/commit/5bfe8f40d2cf362ab58ce26060fffba8487aac31))


### Bug Fixes

* **studio:** 升级 Flutter 修复 Windows 崩溃并保留子任务查询信息 ([#1034](https://github.com/ZR233/anywork/issues/1034)) ([2eb3eb1](https://github.com/ZR233/anywork/commit/2eb3eb166137eb2f1a34de7bd1b66e324de794ce))

## [6.121.0](https://github.com/ZR233/anywork/compare/v6.120.0...v6.121.0) (2026-12-28)


### Features

* **studio:** 统一时间线文件卡片的单击打开、右键菜单和复制操作 ([#1031](https://github.com/ZR233/anywork/issues/1031)) ([581fd40](https://github.com/ZR233/anywork/commit/581fd404156710ed0b207c8f762762f83ef40e86))


### Bug Fixes

* **model:** 修正 HTTP SSE 错误分类并按需保存失败请求与响应 ([#1029](https://github.com/ZR233/anywork/issues/1029)) ([296d996](https://github.com/ZR233/anywork/commit/296d9969d1d6bac61270e928c260adcb3f3e4e7f))


### Refactoring

* **studio:** 复用普通与 ACP 会话的工作流工具、消息跟随和用量布局 ([#1028](https://github.com/ZR233/anywork/issues/1028)) ([21730f3](https://github.com/ZR233/anywork/commit/21730f3d0c0c7887cab243ca0fbbc6e7f8775150))

## [6.120.0](https://github.com/ZR233/anywork/compare/v6.119.0...v6.120.0) (2026-12-28)


### Features

* **studio:** 直达智能体会话并精简 ACP 成员信息 ([#1027](https://github.com/ZR233/anywork/issues/1027)) ([afa4daa](https://github.com/ZR233/anywork/commit/afa4daaf30db9610ebdbe03497fa04582b74e8d2))
* **studio:** 重构宽屏账号页并按额度状态控制委派与自动恢复 ([#1025](https://github.com/ZR233/anywork/issues/1025)) ([fc72b55](https://github.com/ZR233/anywork/commit/fc72b55948d0ef78260dec1e34d8fe04aa32c930))

## [6.119.0](https://github.com/ZR233/anywork/compare/v6.118.0...v6.119.0) (2026-12-28)


### Bug Fixes

* **model:** 让请求阶段的 HTTP/2 瞬态断流进入统一重试 ([#1020](https://github.com/ZR233/anywork/issues/1020)) ([526b1ec](https://github.com/ZR233/anywork/commit/526b1ec324b328666c22d3ed500a83c0648160ed))
* **studio:** 修复隔离 GUI 复制账户启动失败 ([#1023](https://github.com/ZR233/anywork/issues/1023)) ([16a25b7](https://github.com/ZR233/anywork/commit/16a25b706918b7f0b4dd557c8c78e75be03b0d84))
* **studio:** 正确识别 agy ACP 包装的 MCP 工具和工作组分类 ([#1018](https://github.com/ZR233/anywork/issues/1018)) ([0519502](https://github.com/ZR233/anywork/commit/0519502196168f736865f549023eccfe0563918f))
* **studio:** 短暂等待模型响应时保留本组最新思考概要 ([#1019](https://github.com/ZR233/anywork/issues/1019)) ([3a9b692](https://github.com/ZR233/anywork/commit/3a9b6925fdc29fe9977cbbb436b2230a0230e9b9))
* **tool:** 命令等待失败后结束捕获等待并归还执行名额 ([#1022](https://github.com/ZR233/anywork/issues/1022)) ([f922dcf](https://github.com/ZR233/anywork/commit/f922dcfba9785eda133329a74091dec73711ec4b))

## [6.118.0](https://github.com/ZR233/anywork/compare/v6.117.0...v6.118.0) (2026-12-26)


### ⚠ BREAKING CHANGES

* **studio:** 自动分发改用返回的账号标识、profileIds 和统一 modelSelection；自动模式不再接受 acpConfig。既有 ChatGPT 显式计费设置将对后续估算生效。

### Features

* **model:** 重构供应商模拟服务并支持协议校验与故障回放 ([#1014](https://github.com/ZR233/anywork/issues/1014)) ([8a55c63](https://github.com/ZR233/anywork/commit/8a55c63e39a6ee6858de54774ecc04476c00140a))
* **studio:** 支持拖放与 @ 引用会话并按需查阅历史 ([#1016](https://github.com/ZR233/anywork/issues/1016)) ([0521d81](https://github.com/ZR233/anywork/commit/0521d81b2de3905703095bc118209c340651f046))
* **studio:** 统一账号计费和自动选模，接入 agy 全系列参考价 ([#1015](https://github.com/ZR233/anywork/issues/1015)) ([eef6407](https://github.com/ZR233/anywork/commit/eef6407db2fb75c584255fc376f9df0d5989ddb8))


### Bug Fixes

* **studio:** 统一 ACP 与普通会话的工作组条目和活动标题 ([#1011](https://github.com/ZR233/anywork/issues/1011)) ([5a35141](https://github.com/ZR233/anywork/commit/5a35141b4b4f9f997d07da8caf5b5b957090fd01))
* **studio:** 顶栏直达智能体列表并从底栏查看当前详情 ([#1013](https://github.com/ZR233/anywork/issues/1013)) ([c6ae0f0](https://github.com/ZR233/anywork/commit/c6ae0f07a036b867cdfbbcd38e0da888cdaeeb2b))


### Refactoring

* **model:** 分离模型目录、协议能力与账号计价 ([#1010](https://github.com/ZR233/anywork/issues/1010)) ([8bc7f69](https://github.com/ZR233/anywork/commit/8bc7f69978902c20b9009e6c7c2d61d0549f3726))

## [6.117.0](https://github.com/ZR233/anywork/compare/v6.116.0...v6.117.0) (2026-12-26)


### Features

* **studio:** 在右栏分开展示子智能体列表与单个详情，加入猫咪状态动画 ([#1008](https://github.com/ZR233/anywork/issues/1008)) ([024daea](https://github.com/ZR233/anywork/commit/024daeadf8edd820de68fd6290f41a631d35ff6e))
* **studio:** 收敛 ACP 直接子智能体调度架构并补齐双通道验收与 GUI 支持 ([#1009](https://github.com/ZR233/anywork/issues/1009)) ([a5abe9c](https://github.com/ZR233/anywork/commit/a5abe9ce5d735b0b3fa373998a504b345f425cd6))


### Bug Fixes

* **studio:** 修复 Windows 上 SSH 会话粘贴文件后模型无法读取的问题 ([#1007](https://github.com/ZR233/anywork/issues/1007)) ([a814561](https://github.com/ZR233/anywork/commit/a814561ab95868fa7e229e374fc23bc3fa80cda0))
* **studio:** 统一 ACP 会话活动状态，修复等待误报完成与重复唤醒 ([#1005](https://github.com/ZR233/anywork/issues/1005)) ([e2856b2](https://github.com/ZR233/anywork/commit/e2856b21cda715dd376d0e50d5d09ae8a51d2b5f))

## [6.116.0](https://github.com/ZR233/anywork/compare/v6.115.0...v6.116.0) (2026-12-25)


### Features

* **studio:** 在 Native 会话输入框补全 $技能 ([#1004](https://github.com/ZR233/anywork/issues/1004)) ([e844e99](https://github.com/ZR233/anywork/commit/e844e99a0bffd829fa423d833fc3669c3fd48726))
* **studio:** 将输入异常与恢复操作移到输入卡上方 ([#997](https://github.com/ZR233/anywork/issues/997)) ([35a5c40](https://github.com/ZR233/anywork/commit/35a5c40729c93185bf8958087cb9db86b0279c6f))

## [6.115.0](https://github.com/ZR233/anywork/compare/v6.114.0...v6.115.0) (2026-12-24)


### ⚠ BREAKING CHANGES

* **studio:** 调用内置 exec 时必须同时提供非空单行 purpose 和原始 command。

### Features

* **model:** 统一响应空闲超时为 300s 并支持账号级配置 ([#1000](https://github.com/ZR233/anywork/issues/1000)) ([e836034](https://github.com/ZR233/anywork/commit/e83603426011daa0c06b23cba090f062ace27288))
* **studio:** 精简普通与 ACP 工作项并优先显示命令执行目的 ([#1002](https://github.com/ZR233/anywork/issues/1002)) ([d0cf0e7](https://github.com/ZR233/anywork/commit/d0cf0e716ef14c7125d9b27f07c48da0349d0375))


### Bug Fixes

* **agent-runtime:** 修复会话追加消息卡在思考中及停止后继续意图缺失 ([#1001](https://github.com/ZR233/anywork/issues/1001)) ([e07f556](https://github.com/ZR233/anywork/commit/e07f556d4b4f6d2fdc1e7495b911350bb0c9bd9a))
* **studio:** 修复 SSH 断线后共享语言服务阻塞会话续用和删除 ([#998](https://github.com/ZR233/anywork/issues/998)) ([a3ad719](https://github.com/ZR233/anywork/commit/a3ad719fa2673c7ab7ec8456585ebf104f0394d3))

## [6.114.0](https://github.com/ZR233/anywork/compare/v6.113.0...v6.114.0) (2026-12-24)


### Features

* **studio:** 区分全局与项目设置并支持从项目菜单直达 ([#993](https://github.com/ZR233/anywork/issues/993)) ([871eb46](https://github.com/ZR233/anywork/commit/871eb46f01b41ac18d41878f84c9e7d68e447899))


### Bug Fixes

* **model:** 隔离 WebSocket 续接状态并区分 OpenAI 请求与会话标识 ([#992](https://github.com/ZR233/anywork/issues/992)) ([bec9cb6](https://github.com/ZR233/anywork/commit/bec9cb64b6376e60bec4be852f645e6913f563aa))
* **studio:** loop 等待新事件时显示等待中 ([#990](https://github.com/ZR233/anywork/issues/990)) ([7c731d8](https://github.com/ZR233/anywork/commit/7c731d8da990aec7b5c3fae506be38e8bd9a0d79))
* **studio:** 精简会话时间线并按需显示最终回复操作栏 ([#995](https://github.com/ZR233/anywork/issues/995)) ([f549633](https://github.com/ZR233/anywork/commit/f549633f355ab0b16bb6f5d134f433e25d847812))
* **studio:** 避免清理其他工作树时阻塞同一主机上的会话恢复 ([#994](https://github.com/ZR233/anywork/issues/994)) ([9247397](https://github.com/ZR233/anywork/commit/92473979b1b8aff667d751ce19cbaf1c9d862a75))


### Refactoring

* **studio:** 按调用明细查询用量、费用与模型性能 ([#996](https://github.com/ZR233/anywork/issues/996)) ([cb1a5f7](https://github.com/ZR233/anywork/commit/cb1a5f773c6e78c4575d10c2a69d33f798593e41))

## [6.113.0](https://github.com/ZR233/anywork/compare/v6.112.0...v6.113.0) (2026-12-24)


### Bug Fixes

* **studio:** 改善设置页在窄窗、短窗和大字号下的布局与导航 ([#986](https://github.com/ZR233/anywork/issues/986)) ([ad29b76](https://github.com/ZR233/anywork/commit/ad29b7617bd5c62700b379e7977926a78de5af6e))
* **studio:** 模型继续推理时停止重复展示已结束的进度文字 ([#987](https://github.com/ZR233/anywork/issues/987)) ([6d7ef7e](https://github.com/ZR233/anywork/commit/6d7ef7e946a82f552ca8517be70dac75cf4751b9))

## [6.112.0](https://github.com/ZR233/anywork/compare/v6.111.0...v6.112.0) (2026-12-23)


### Features

* **studio:** 统一技能与 MCP 来源标签及时间线展示 ([#983](https://github.com/ZR233/anywork/issues/983)) ([a5a8ee2](https://github.com/ZR233/anywork/commit/a5a8ee2996c9244c33ffdaae7678616e585bd900))
* **studio:** 统计费用页新增当天（本地 0 点起算）范围 ([#981](https://github.com/ZR233/anywork/issues/981)) ([e280334](https://github.com/ZR233/anywork/commit/e280334ab3bd1ccef86198939ca2811b062de110))


### Bug Fixes

* **model:** 修复 ChatGPT 订阅缓存命中率偏低并对齐 Pi 会话请求头 ([#984](https://github.com/ZR233/anywork/issues/984)) ([3ed9a88](https://github.com/ZR233/anywork/commit/3ed9a883263f01375d7f3368cffd55049a4bd4a5))

## [6.111.0](https://github.com/ZR233/anywork/compare/v6.110.0...v6.111.0) (2026-12-23)


### Bug Fixes

* **studio:** 模型回执到达前保留已完成输出的身份，避免重复写入历史 ([#979](https://github.com/ZR233/anywork/issues/979)) ([2701aa1](https://github.com/ZR233/anywork/commit/2701aa1edef7e272490e84902ab6d009823dea51))
* **studio:** 让 ChatGPT 订阅和 MiniMax 用量请求遵循系统代理 ([#980](https://github.com/ZR233/anywork/issues/980)) ([c28c9f5](https://github.com/ZR233/anywork/commit/c28c9f5e697bf6a3b6f4f21fde5ebbb605bffee1))


### Refactoring

* **test:** 精简 Rust 工作区测试并将性能基准移出 CI ([#976](https://github.com/ZR233/anywork/issues/976)) ([18a85d3](https://github.com/ZR233/anywork/commit/18a85d3851710523d07bea51d008c9d0b92e4180))

## [6.110.0](https://github.com/ZR233/anywork/compare/v6.109.0...v6.110.0) (2026-12-23)


### ⚠ BREAKING CHANGES

* **studio:** pl-model-wire 的 sse_frames 移除内容类型策略参数，所有调用方要求事件流媒体类型。pause_usage 接收明确的暂停原因。
* **agent-runtime:** LoopEventBatch.events 直接交付 CoreLiveEvent。原 CoreEvent 调用方通过 next_update 消费实时更新，通过 observe 或 effects 读取提交正文。

### Bug Fixes

* **studio:** 修复 ChatGPT 订阅发送，分层编排模型协议栈并精简账号界面 ([#974](https://github.com/ZR233/anywork/issues/974)) ([048bd6d](https://github.com/ZR233/anywork/commit/048bd6d4fd08b93681217651ea35ea83ff8a50e3))


### Refactoring

* **agent-runtime:** 按业务阶段重构 Native Agent Loop ([#975](https://github.com/ZR233/anywork/issues/975)) ([fcbece0](https://github.com/ZR233/anywork/commit/fcbece0d35397c33439c19518835da1cfe64ec63))
* **agent-runtime:** 按执行阶段组织 Agent Loop，统一实时增量、快照与重同步 ([#972](https://github.com/ZR233/anywork/issues/972)) ([88d6c11](https://github.com/ZR233/anywork/commit/88d6c11b1b547369f6ed5a49da02abce9ef662e2))

## [6.109.0](https://github.com/ZR233/anywork/compare/v6.108.0...v6.109.0) (2026-12-22)


### ⚠ BREAKING CHANGES

* **model-auth:** 统一 GPT 订阅至官方 SIWC 开源客户端协议 ([#970](https://github.com/ZR233/anywork/issues/970))
* **runtime:** 移除内部旧观察总线与订阅接口（`LoopEventBus`、`ApiTelemetryBus`、`MetaEventBus`、`OnStatisticsObservation`、`LiveForwarder`、`BridgeAgentStatisticsFeed`、`open_agent_statistics_feed`、`record_native_thread`、`ApiCallEventSink::publish`），无兼容别名或双路径；`calls.sqlite` 升级至 Schema 15（`PRAGMA user_version = 6`），迁移前自动备份 `.v14.*.bak`。

### Refactoring

* **model-auth:** 统一 GPT 订阅至官方 SIWC 开源客户端协议 ([#970](https://github.com/ZR233/anywork/issues/970)) ([cb35436](https://github.com/ZR233/anywork/commit/cb35436d591c76d4f6a57292f5911142d323cc02))
* **runtime:** 统一 Agent Loop/API/ACP 状态与事件观察并重构字段级统计证据 ([#968](https://github.com/ZR233/anywork/issues/968)) ([7b6718d](https://github.com/ZR233/anywork/commit/7b6718d5b9b8f8af7941d6a3bd540b9e41542b03))
* **studio:** 重构 ACP 会话时间线界面并统一复用 Normal 共享组件 ([#966](https://github.com/ZR233/anywork/issues/966)) ([88dbd0e](https://github.com/ZR233/anywork/commit/88dbd0e431018a65d70e100df1c5b51aa33e779e))

## [6.108.0](https://github.com/ZR233/anywork/compare/v6.107.0...v6.108.0) (2026-12-21)


### Bug Fixes

* **model:** 修复 ChatGPT 订阅模型目录刷新失败并升级 client_version 至 0.179.0 ([#963](https://github.com/ZR233/anywork/issues/963)) ([eddfdd8](https://github.com/ZR233/anywork/commit/eddfdd86e2a5aae78c235bc827064ef4851c6293))


### Performance

* **any-agent:** 单 Owner 循环内统一业务命令取批与用户消息插入 ([#962](https://github.com/ZR233/anywork/issues/962)) ([18b860f](https://github.com/ZR233/anywork/commit/18b860fb28fbbe84d4e35685aa89ca5d064dd514))

## [6.107.0](https://github.com/ZR233/anywork/compare/v6.106.0...v6.107.0) (2026-12-20)


### ⚠ BREAKING CHANGES

* **studio:** 合并 ModelProgressSender/ModelMemberSender 为 ModelStreamSender，并移除死枚举变体 ExecutionPhase::AwaitingAdmission 及零调用 API。

### Refactoring

* **studio:** 重构 Agent Loop 与会话所有权树、修复跨会话串台并全面动态化 ACP 权限配置 ([#958](https://github.com/ZR233/anywork/issues/958)) ([6d7f741](https://github.com/ZR233/anywork/commit/6d7f741b59613b7bba30ca5036d0ca974f6c4ca7))

## [6.106.0](https://github.com/ZR233/anywork/compare/v6.105.0...v6.106.0) (2026-12-20)


### Features

* **studio:** 侧边栏项目行整行折叠展开及全界面点击热区优化 ([#951](https://github.com/ZR233/anywork/issues/951)) ([56016b7](https://github.com/ZR233/anywork/commit/56016b7976a1df83ca20d4c258b879f78bde3177))
* **studio:** 实时采集 AGY 逐次调用统计并增量更新统计视图 ([#953](https://github.com/ZR233/anywork/issues/953)) ([697194b](https://github.com/ZR233/anywork/commit/697194bb89545ca167a18536477048943cd5fdb2))


### Bug Fixes

* **model:** 修复 Responses 帧故障恢复、请求超时退避和路由限流分类 ([#954](https://github.com/ZR233/anywork/issues/954)) ([9c2857d](https://github.com/ZR233/anywork/commit/9c2857d179615dcfa0e1cb649564cad9cfff1ceb))
* **studio:** 根治多会话死锁与跨会话锁竞争并清理历史遗留 ([#955](https://github.com/ZR233/anywork/issues/955)) ([64700f1](https://github.com/ZR233/anywork/commit/64700f120f4b4cef0f5e3a2723efed668ca7d742))
* **studio:** 统一子智能体异常终态判定并补齐报告重放的唤醒租约结算 ([#956](https://github.com/ZR233/anywork/issues/956)) ([8a74948](https://github.com/ZR233/anywork/commit/8a74948d1f3ea28c962e3ac7a0bcc875c1070b6a))

## [6.105.0](https://github.com/ZR233/anywork/compare/v6.104.0...v6.105.0) (2026-12-18)


### Features

* **studio:** 统一 MCP 延迟发现、mcp.call 直返与 ACP Worktree/GUI 对齐 ([#950](https://github.com/ZR233/anywork/issues/950)) ([96987f4](https://github.com/ZR233/anywork/commit/96987f43c9c6299fc8ea9f0ea93ea543b71a62df))


### Bug Fixes

* **remote-helper:** 限定非 Unix 只读属性清理的 Clippy 例外 ([#946](https://github.com/ZR233/anywork/issues/946)) ([bcfde78](https://github.com/ZR233/anywork/commit/bcfde788541a3183957e0e1494f6163ed0cba4e0))
* **studio:** 支持 ACP 转发器 Host MCP 自动放行与会话记忆授权 ([#947](https://github.com/ZR233/anywork/issues/947)) ([c6a5a70](https://github.com/ZR233/anywork/commit/c6a5a7033e0cf4dd0bc0e84cb4c2980821460af7))

## [6.104.0](https://github.com/ZR233/anywork/compare/v6.103.0...v6.104.0) (2026-12-18)


### Features

* **studio:** support live model switching with history projection ([#938](https://github.com/ZR233/anywork/issues/938)) ([d26d3ef](https://github.com/ZR233/anywork/commit/d26d3ef1f6575a806def686b9bf4989940ddbdc8))


### Bug Fixes

* **studio:** 修复工作树会话归档与删除失败问题 ([#945](https://github.com/ZR233/anywork/issues/945)) ([5a4e0aa](https://github.com/ZR233/anywork/commit/5a4e0aa8202cafe44fa728f16fe2b0c8d91ba086))


### Refactoring

* **studio-runtime:** centralize domain state cells ([#935](https://github.com/ZR233/anywork/issues/935)) ([6a96159](https://github.com/ZR233/anywork/commit/6a9615966803e8e256ca52e44c9e2d551803664c))

## [6.103.0](https://github.com/ZR233/anywork/compare/v6.102.0...v6.103.0) (2026-12-17)


### Features

* **studio:** 新增零暗示分发能力 Bench 并优化 Native/ACP 复用调度提示词 ([#941](https://github.com/ZR233/anywork/issues/941)) ([18b0b16](https://github.com/ZR233/anywork/commit/18b0b16a7d6e9bf8958501c5527626abf2e4b932))
* **studio:** 重构工作树会话模式并迁至用户目录 ([#942](https://github.com/ZR233/anywork/issues/942)) ([d358586](https://github.com/ZR233/anywork/commit/d3585863290c5e1dc7c5c0fd330f7ca005f4c7c2))

## [6.102.0](https://github.com/ZR233/anywork/compare/v6.101.0...v6.102.0) (2026-12-17)


### Bug Fixes

* **studio:** 启动恢复跳过孤儿 agentClose 目录投影并保留物理工作树封口 ([#936](https://github.com/ZR233/anywork/issues/936)) ([c1dddfd](https://github.com/ZR233/anywork/commit/c1dddfd8bfbb48c1857effa46beeafa411ae72fc))
* **studio:** 禁用 agy CLI 自身自动更新以消除 Windows 弹窗 ([#940](https://github.com/ZR233/anywork/issues/940)) ([648de71](https://github.com/ZR233/anywork/commit/648de716bfd0b2445797d3b91a770c96ad7563b3))

## [6.101.0](https://github.com/ZR233/anywork/compare/v6.100.0...v6.101.0) (2026-12-17)


### ⚠ BREAKING CHANGES

* **studio:** 移除 HistorySink 回调、ExecutionOrderIndex 共享锁、QueueFull 与 pressure_paused；Agent Loop 通过无锁单向通道 ThreadPersistenceLink 投递提交，仅真实写入硬故障经 watch::Receiver<StorageSignal> 通知安全点暂停。

### Features

* **studio:** 统一 Native 与 ACP 自动委派提示词并新增手动真实模型评测套件 ([#931](https://github.com/ZR233/anywork/issues/931)) ([fc4dd5a](https://github.com/ZR233/anywork/commit/fc4dd5a44f2510ec420b413fc91d622b7a1f3877))


### Bug Fixes

* **studio:** 解耦执行循环与持久化为单向通道并消除背压死锁 ([#934](https://github.com/ZR233/anywork/issues/934)) ([4e8af3d](https://github.com/ZR233/anywork/commit/4e8af3db02555e6372b25f56f8dab023cf40ade7))


### Performance

* **studio-runtime:** reduce close-state lock acquisitions ([#933](https://github.com/ZR233/anywork/issues/933)) ([bac49fb](https://github.com/ZR233/anywork/commit/bac49fbbdc073244c4505e5b39fe919f318cb458))


### Refactoring

* **studio-runtime:** unify runtime adapters and close naming ([#930](https://github.com/ZR233/anywork/issues/930)) ([89880ea](https://github.com/ZR233/anywork/commit/89880ea44e265c622a1e8f7194b17a48deba3aa0))

## [6.100.0](https://github.com/ZR233/anywork/compare/v6.99.0...v6.100.0) (2026-12-16)


### Features

* **studio:** 优化运行时右侧栏工作流图视觉层级与下一步动效 ([#928](https://github.com/ZR233/anywork/issues/928)) ([cbf9ae2](https://github.com/ZR233/anywork/commit/cbf9ae2e01aee601d5c6509447140fa1006cfdd4))
* **studio:** 支持从列表菜单和详情启停账号，已停用账号置底 ([#925](https://github.com/ZR233/anywork/issues/925)) ([c6fbb01](https://github.com/ZR233/anywork/commit/c6fbb010e901b742597ad2cabca7d7d598a9e696))


### Bug Fixes

* **model:** 避免无公开片段的推理项耗尽模型输出缓冲区 ([#929](https://github.com/ZR233/anywork/issues/929)) ([57ef013](https://github.com/ZR233/anywork/commit/57ef013c6380535df48ca802c5ae8329ed62544c))
* **studio:** 优化智谱内置 MCP 在账号不可用时的灰态与会话过滤 ([#924](https://github.com/ZR233/anywork/issues/924)) ([7246a2d](https://github.com/ZR233/anywork/commit/7246a2d6c938120a5d6300ca6026c0098daf4705))
* **studio:** 修复关闭时机器人裁决死锁并减少跨会话存储阻塞 ([#927](https://github.com/ZR233/anywork/issues/927)) ([bb1684f](https://github.com/ZR233/anywork/commit/bb1684fd448f3d6d3445ea203c3814bdf6901a69))
* **studio:** 共享目录集中验收，并将 Kubernetes Rust 重写纳入 dev 基准 ([#922](https://github.com/ZR233/anywork/issues/922)) ([c0db1c8](https://github.com/ZR233/anywork/commit/c0db1c83720d4eeb14b8db8266286746d86927bb))
* **studio:** 解除工具执行对保存回执的等待并修复会话删除卡死 ([#923](https://github.com/ZR233/anywork/issues/923)) ([2bb3d51](https://github.com/ZR233/anywork/commit/2bb3d511c81a047c0abcb24d8dbd5ade3430da7c))

## [6.99.0](https://github.com/ZR233/anywork/compare/v6.98.0...v6.99.0) (2026-12-16)


### Bug Fixes

* **model:** 默认向 OpenAI 及兼容网关的 Responses 请求发送缓存键 ([#920](https://github.com/ZR233/anywork/issues/920)) ([20e98c5](https://github.com/ZR233/anywork/commit/20e98c596f3cce6654e836d5efc7ecbce503c11f))
* **runtime:** 隔离共享子系统的并发故障 ([#919](https://github.com/ZR233/anywork/issues/919)) ([402de47](https://github.com/ZR233/anywork/commit/402de4795dbe5dd9adad1c838f3598f362d87922))

## [6.98.0](https://github.com/ZR233/anywork/compare/v6.97.0...v6.98.0) (2026-12-16)


### ⚠ BREAKING CHANGES

* **agent-runtime:** ModelRequest 需要 cache_scope_id，PromptCacheScope::thread 改用 conversation，移除 derive_prompt_cache_key。

### Bug Fixes

* **agent-runtime:** 分离会话缓存作用域与执行线程身份 ([#918](https://github.com/ZR233/anywork/issues/918)) ([caea7f3](https://github.com/ZR233/anywork/commit/caea7f37f1fd7b16e8f672fe19acff5b28b3442c))
* **agent-runtime:** 按工具能力检索并分层展示 API 候选 ([#914](https://github.com/ZR233/anywork/issues/914)) ([ce20842](https://github.com/ZR233/anywork/commit/ce20842b8745d09dbf01ef1cc1efec82b5cd5cd2))
* **agent-runtime:** 支持 api 工具发现的多词关键词检索与覆盖度排序 ([#913](https://github.com/ZR233/anywork/issues/913)) ([104e34d](https://github.com/ZR233/anywork/commit/104e34dd9236e873b78f5659b2e73af94933b65f))
* **studio:** 从内存保存会话上下文并分离模型输出与历史写入额度 ([#917](https://github.com/ZR233/anywork/issues/917)) ([067bd36](https://github.com/ZR233/anywork/commit/067bd3615d90c087d90cffb843052d0a57d3bb58))

## [6.97.0](https://github.com/ZR233/anywork/compare/v6.96.0...v6.97.0) (2026-12-15)


### ⚠ BREAKING CHANGES

* **studio:** 清理历史遗留与空壳模块，退役 demo 入口并收束全部领域句柄 ([#906](https://github.com/ZR233/anywork/issues/906))

### Features

* **studio:** 为 agy CLI 与自托管 agy server 账号显示品牌图标 ([#904](https://github.com/ZR233/anywork/issues/904)) ([1898452](https://github.com/ZR233/anywork/commit/18984526129a9d34ce2ea680e09ca4e56b8798df))


### Bug Fixes

* **studio:** 修复空思考行和压缩期间工作流更新导致的轮次失败 ([#905](https://github.com/ZR233/anywork/issues/905)) ([446067c](https://github.com/ZR233/anywork/commit/446067c1031f12b2252698eb5ac23d0cd151d4d5))
* **studio:** 恢复 agy 调用 Anywork Host MCP 时的一次性自动允许 ([#902](https://github.com/ZR233/anywork/issues/902)) ([502f8ce](https://github.com/ZR233/anywork/commit/502f8cef783ba514a29dd15209809156be51a2f3))
* **studio:** 统一桌面设置页视觉层级与对齐，优化首页侧栏与多页人因布局 ([#908](https://github.com/ZR233/anywork/issues/908)) ([be7deca](https://github.com/ZR233/anywork/commit/be7deca10aa723f39b337511190b26e7c19aa98f))


### Refactoring

* **studio:** 清理历史遗留与空壳模块，退役 demo 入口并收束全部领域句柄 ([#906](https://github.com/ZR233/anywork/issues/906)) ([078b95f](https://github.com/ZR233/anywork/commit/078b95fa0171163db4a3bc33d18ef73b2483ec3d))

## [6.96.0](https://github.com/ZR233/anywork/compare/v6.95.0...v6.96.0) (2026-12-15)


### Features

* **bench:** 按版本展示历史趋势并对比 Anywork 6.95.0 与 Codex CLI 0.177.4 ([#897](https://github.com/ZR233/anywork/issues/897)) ([e5c3e71](https://github.com/ZR233/anywork/commit/e5c3e71eaa6b1616151ffba259802229e76c046c))
* **studio:** 优化平衡选模与 Lua 调用，更新 Wasm SIMD 基准对照 ([#899](https://github.com/ZR233/anywork/issues/899)) ([db62811](https://github.com/ZR233/anywork/commit/db628110b191b02c2ec7891e52c5c84869c2f419))
* **studio:** 自动接入 DeepSeek 电脑操作并简化 MCP 配置 ([#896](https://github.com/ZR233/anywork/issues/896)) ([25ebd82](https://github.com/ZR233/anywork/commit/25ebd8254c5602328ba6a15281d605a504351419))


### Bug Fixes

* **model:** 移除模型回放的固定字节上限 ([#900](https://github.com/ZR233/anywork/issues/900)) ([e871fa7](https://github.com/ZR233/anywork/commit/e871fa7ee55725f47b30789c4ebe890a17164792))
* **model:** 精简 Responses 历史请求并修复 WebSocket 误触发全量重传 ([#901](https://github.com/ZR233/anywork/issues/901)) ([9cd9590](https://github.com/ZR233/anywork/commit/9cd95903ea0f13283b7a2e02ae16ccdde38bb18a))

## [6.95.0](https://github.com/ZR233/anywork/compare/v6.94.0...v6.95.0) (2026-12-15)


### Features

* **harbor:** 用双测例评估自主探索、并行开发和上下文缓存 ([#891](https://github.com/ZR233/anywork/issues/891)) ([1d3a36e](https://github.com/ZR233/anywork/commit/1d3a36ece205f28399bfab56d804b4ce4e1e926d))
* **studio:** 优化自动选模、串行派发与增量验收 ([#894](https://github.com/ZR233/anywork/issues/894)) ([9d83518](https://github.com/ZR233/anywork/commit/9d835180c401d64c47d96d9fb77c7fbc29703013))


### Bug Fixes

* **studio:** 按交接后的决策难度和验收成本优化执行者选模 ([#895](https://github.com/ZR233/anywork/issues/895)) ([8312020](https://github.com/ZR233/anywork/commit/8312020fdd5725488a8df25c6cb2b4877e4fedd8))


### Refactoring

* **runtime:** 统一会话首发与生命周期，拆分宿主服务和后台任务依赖 ([#890](https://github.com/ZR233/anywork/issues/890)) ([b86d1d9](https://github.com/ZR233/anywork/commit/b86d1d98d5c202ada9b92239ccbfa957e842bb16))

## [6.94.0](https://github.com/ZR233/anywork/compare/v6.93.0...v6.94.0) (2026-12-13)


### ⚠ BREAKING CHANGES

* **agent-runtime:** discover_tools 和 anywork_discover_tools 改为 api 和 anywork_api，删除 op 及旧入口。用 group 和 query 检索，用 ids 选择签名，按需加 full=true。

### Bug Fixes

* **studio:** 修复 Markdown 相对图片和文件链接带查询参数时无法读取的问题 ([#883](https://github.com/ZR233/anywork/issues/883)) ([e10fd54](https://github.com/ZR233/anywork/commit/e10fd54933ffb578911504b6eb2938ac2f314491))


### Refactoring

* **agent-runtime:** 统一 api 工具发现和 MCP、LSP 动态加载 ([#888](https://github.com/ZR233/anywork/issues/888)) ([2eb6f3c](https://github.com/ZR233/anywork/commit/2eb6f3cecf68c96a184f6e3432aef49e7033d57c))
* **runtime:** Native 和 ACP 按工具结束计时，默认 30 秒提醒并支持 idle_ms ([#887](https://github.com/ZR233/anywork/issues/887)) ([9ff5cee](https://github.com/ZR233/anywork/commit/9ff5ceea1619a8278805cb1bec7f45b41adc215f))
* **worktree:** 内置 Git 并统一本地与远端工作树生命周期 ([#876](https://github.com/ZR233/anywork/issues/876)) ([e1adc01](https://github.com/ZR233/anywork/commit/e1adc014f690f0c7689becab0c5b3bc0d857fa59))

## [6.93.0](https://github.com/ZR233/anywork/compare/v6.92.0...v6.93.0) (2026-12-13)


### Bug Fixes

* **runtime:** Native 与 ACP Host MCP 静默五分钟唤醒并记录 Astra 自动委派基准 ([#882](https://github.com/ZR233/anywork/issues/882)) ([c801965](https://github.com/ZR233/anywork/commit/c801965aec2ada362891632e495dbda1893909c2))

## [6.92.0](https://github.com/ZR233/anywork/compare/v6.91.0...v6.92.0) (2026-12-12)


### Features

* **remote:** 复用 SSH 工作区映射只读网络盘并支持文档链接 ([#879](https://github.com/ZR233/anywork/issues/879)) ([a269f0e](https://github.com/ZR233/anywork/commit/a269f0e90dbddef8b5e096499dea39e6e5226845))


### Performance

* **runtime:** 分离任务事实与协作建议，支持主智能体自主规划并对照实测 ([#880](https://github.com/ZR233/anywork/issues/880)) ([0b21dd6](https://github.com/ZR233/anywork/commit/0b21dd683e8dca71e68b0a0abd8954a71124f7a9))

## [6.91.0](https://github.com/ZR233/anywork/compare/v6.90.0...v6.91.0) (2026-12-12)


### Bug Fixes

* **agent:** 修复 Native agent_once 串行派发，补充 DeepSeek 多子智能体对照 ([#878](https://github.com/ZR233/anywork/issues/878)) ([455c8b4](https://github.com/ZR233/anywork/commit/455c8b4bce0aedddf34a4b32570270f65ea5a54e))


### Refactoring

* **agent:** 精简子智能体协作与工作流，加入共享预算及 DeepSeek 对照数据 ([#874](https://github.com/ZR233/anywork/issues/874)) ([4868de8](https://github.com/ZR233/anywork/commit/4868de884702fcaa4521678c9d1347c9c4e747ab))

## [6.90.0](https://github.com/ZR233/anywork/compare/v6.89.0...v6.90.0) (2026-12-12)


### ⚠ BREAKING CHANGES

* **lifecycle:** anywk result.json uses schema v5; run and event records stay v4. Use the matching Harbor adapter for current runs.

### Features

* **studio:** 按账号控制原生远程压缩 ([#869](https://github.com/ZR233/anywork/issues/869)) ([c7729aa](https://github.com/ZR233/anywork/commit/c7729aa14f7417fc6cde3f572b1b233f7653e4d1))


### Bug Fixes

* **harbor:** 修复工作区文件权限并提交 DeepSeek Flash 的 Codex 与 anywk 基线 ([#873](https://github.com/ZR233/anywork/issues/873)) ([94e187b](https://github.com/ZR233/anywork/commit/94e187bdee6c7fe02004249a2997162dc4d03012))
* **lsp:** 避免向已退出的服务发送关闭握手，修复 Linux CI ([#872](https://github.com/ZR233/anywork/issues/872)) ([bea92ca](https://github.com/ZR233/anywork/commit/bea92ca287d64c3b81c816e5a82c73934227a68d))
* **model:** 恢复 GPT-6.3 Astra 同步并支持 Responses 音频附件 ([#871](https://github.com/ZR233/anywork/issues/871)) ([ddc8bcb](https://github.com/ZR233/anywork/commit/ddc8bcbc0848abaa727709ae6301707fe36e5ca4))
* **release:** 恢复 Windows 发布构建的 unzip 依赖 ([5deba27](https://github.com/ZR233/anywork/commit/5deba2784ae411d8b5f01375be2671b9d46d58f0))


### Refactoring

* **lifecycle:** 分离执行结算、数据封口与资源关停 ([#868](https://github.com/ZR233/anywork/issues/868)) ([d813711](https://github.com/ZR233/anywork/commit/d81371139e59b9c7b845902628feeba48143a13c))

## [6.89.0](https://github.com/ZR233/anywork/compare/v6.88.0...v6.89.0) (2026-12-11)


### Features

* **harbor:** 支持直连参数基准、历史报告发布与 Pages 图表页 ([#861](https://github.com/ZR233/anywork/issues/861)) ([29ac4e5](https://github.com/ZR233/anywork/commit/29ac4e58f4d462be243d3d9f73edcaebfb15744d))
* **studio:** 展示 Antigravity CLI 的账户额度 ([#860](https://github.com/ZR233/anywork/issues/860)) ([3790278](https://github.com/ZR233/anywork/commit/37902785bee7f1f3825e9f88c0bc2d1880f34faa))


### Bug Fixes

* **studio:** 恢复 LSP 技能主动使用引导 ([#864](https://github.com/ZR233/anywork/issues/864)) ([24c835b](https://github.com/ZR233/anywork/commit/24c835b783ad19671a924974b8b048c4133d7e9c))
* 修复过期观察与 ACP 进程回收顺序导致的偶发 CI 失败 ([#866](https://github.com/ZR233/anywork/issues/866)) ([345713b](https://github.com/ZR233/anywork/commit/345713ba03ac50f771560f5663f994626b657859))


### Refactoring

* **studio:** 精简 Runtime 并迁移领域所有权 ([#845](https://github.com/ZR233/anywork/issues/845)) ([7402d24](https://github.com/ZR233/anywork/commit/7402d24309d76ecaa23ce03809aed7cd9fd86086))

## [6.88.0](https://github.com/ZR233/anywork/compare/v6.87.0...v6.88.0) (2026-12-11)


### Refactoring

* **studio:** 常驻 Native Lua 工具声明并按需发现 ([#858](https://github.com/ZR233/anywork/issues/858)) ([523d74d](https://github.com/ZR233/anywork/commit/523d74d438e934a934c5633371f8cd89af17c979))
* **studio:** 规格先行的实施派发、局部自治与动态执行者接管 ([#854](https://github.com/ZR233/anywork/issues/854)) ([73dd9fd](https://github.com/ZR233/anywork/commit/73dd9fd2c3de1be51c2669b7ac96841959c0741c))

## [6.87.0](https://github.com/ZR233/anywork/compare/v6.86.0...v6.87.0) (2026-12-10)


### ⚠ BREAKING CHANGES

* **studio:** [instructions].base_override 仅替换 system 段并保留 host-contract 与各渠道/模式基础段；内置技能发布目录由 <home>/studio/skills/.system/ 迁移至 <home>/studio/builtin/skills/。

### Features

* **studio:** 支持账号启停并按供应商保留模型评价 ([#852](https://github.com/ZR233/anywork/issues/852)) ([2ad11de](https://github.com/ZR233/anywork/commit/2ad11de235f05bf4cf234ca99fc867b77a5dfbe5))


### Bug Fixes

* **studio:** 修复持久 ID 跨重启冲突 ([#850](https://github.com/ZR233/anywork/issues/850)) ([848abf0](https://github.com/ZR233/anywork/commit/848abf0e8f01a9a6ba82b1979d9a52d14c321588))


### Refactoring

* **studio:** 统一提示词与 Skill 内置资源机制并支持 Preserve 调试启动 ([#849](https://github.com/ZR233/anywork/issues/849)) ([073b6e8](https://github.com/ZR233/anywork/commit/073b6e8bfe869d07172eace93123e82416370c4b))

## [6.86.0](https://github.com/ZR233/anywork/compare/v6.85.0...v6.86.0) (2026-12-10)


### Bug Fixes

* **prompts:** clarify Native Turn continuation and completion ([#846](https://github.com/ZR233/anywork/issues/846)) ([be7abb3](https://github.com/ZR233/anywork/commit/be7abb333580ee8fef586ec3820fc4884791157f))

## [6.85.0](https://github.com/ZR233/anywork/compare/v6.84.0...v6.85.0) (2026-12-10)


### ⚠ BREAKING CHANGES

* **session-note:** read_session_note/search_session_note 与 list_sessions/search_session_messages 在末页省略 nextStartLine/nextCursor/cursor（Lua 中表现为 nil）而非输出显式 null；可选输入字段显式传入 null 时直接返回 invalid_argument 诊断而非静默回退默认值；pl-tool-session-note 移除未使用的 SessionNote 导出类型与 pl-protocol 依赖。
* **acp:** 事件驱动等待、结果交付与续跑 ([#841](https://github.com/ZR233/anywork/issues/841))
* **observation:** 本系列移除了 Dart SDK 纯快照领域的专用观察入口和镜像 Store；消费者改用 observe<T>(key)。
* **studio:** 删除 pl-studio-server、Studio 产品 HTTP API、Dart HTTP Composer 和 bots_protocol_observe。

### Features

* **acp:** 事件驱动等待、结果交付与续跑 ([#841](https://github.com/ZR233/anywork/issues/841)) ([29154c4](https://github.com/ZR233/anywork/commit/29154c4dde74a69b6f2b46b523e7da0a71fd73b5))


### Bug Fixes

* **model:** 修复 MiniMax 压缩摘要请求被拒绝 ([#840](https://github.com/ZR233/anywork/issues/840)) ([7010595](https://github.com/ZR233/anywork/commit/701059510553f61b2fb44b55a9bc75fa1c71b9ce))
* **runtime:** 匹配子智能体报告、精确查证并验证可靠交付 ([#834](https://github.com/ZR233/anywork/issues/834)) ([67902d2](https://github.com/ZR233/anywork/commit/67902d2f6d00b6e62719ce35660472347f00f026))
* **runtime:** 完整交付子智能体报告并移除过程数据 ([#829](https://github.com/ZR233/anywork/issues/829)) ([2f8cee9](https://github.com/ZR233/anywork/commit/2f8cee977826cb3b75a11512260742a80221ddff))
* **session-note:** 省略末页分页游标、拒绝显式 null 输入并重构补丁校验 ([#844](https://github.com/ZR233/anywork/issues/844)) ([3c5ce1e](https://github.com/ZR233/anywork/commit/3c5ce1e0fdedd0292864abfabc2762b805313d95)), closes [#843](https://github.com/ZR233/anywork/issues/843)
* **studio:** 在持久化关闭前校验子智能体工作树交付 ([#836](https://github.com/ZR233/anywork/issues/836)) ([c5b4b02](https://github.com/ZR233/anywork/commit/c5b4b029e86a2bf3f7434c08d3b03b677ab3f616))
* **studio:** 恢复飞书会话时升级旧历史库 ([#839](https://github.com/ZR233/anywork/issues/839)) ([c5bf50c](https://github.com/ZR233/anywork/commit/c5bf50c46f3e43c7664f292249e0faaf346eac03))
* **studio:** 精简时间线读图结果 ([#838](https://github.com/ZR233/anywork/issues/838)) ([cb1dffc](https://github.com/ZR233/anywork/commit/cb1dffcebeb8d4bf3d990c8c9c9abf33a6c393a4))
* **studio:** 精简重连状态与时间线恢复提示 ([#842](https://github.com/ZR233/anywork/issues/842)) ([084e170](https://github.com/ZR233/anywork/commit/084e1707351659e0c27b72fe7eef34767007096a))


### Refactoring

* **observation:** 清理快照镜像并验证跨桥关闭 ([#835](https://github.com/ZR233/anywork/issues/835)) ([c007ea3](https://github.com/ZR233/anywork/commit/c007ea337afeef1d786f91406c12d60853a4c7c7))
* **studio:** 退役独立 HTTP 服务及配套观察入口 ([#832](https://github.com/ZR233/anywork/issues/832)) ([789a2cd](https://github.com/ZR233/anywork/commit/789a2cd539c4206ef0b5dcb98c724fa87c66e38a))

## [6.84.0](https://github.com/ZR233/anywork/compare/v6.83.0...v6.84.0) (2026-12-09)


### Bug Fixes

* **studio:** 修复旧调用统计库导致的启动失败 ([#827](https://github.com/ZR233/anywork/issues/827)) ([b1d679b](https://github.com/ZR233/anywork/commit/b1d679bc02b401bf5381a28fd8bc336da1849c03))

## [6.83.0](https://github.com/ZR233/anywork/compare/v6.82.0...v6.83.0) (2026-12-08)


### ⚠ BREAKING CHANGES

* **studio:** 早于保留窗口的历史持久化格式（History < 27、Config < 34、Catalog < 8、Calls < 13、旧 v2/ 目录布局及旧版 LSP/MCP/Mode/BotConfig 配置）不再自动迁移，启动检测到时 fail-closed 拒绝并完整保留磁盘原件。

### Bug Fixes

* **agent-runtime:** 支持 ACP 根会话评价直接 Native 子智能体 ([#819](https://github.com/ZR233/anywork/issues/819)) ([f74a804](https://github.com/ZR233/anywork/commit/f74a804e2bd4b1be6d65e427fda7f80e04c44429))
* **studio:** 冲突评价错误提示已保存修订号 ([#826](https://github.com/ZR233/anywork/issues/826)) ([fbfa61b](https://github.com/ZR233/anywork/commit/fbfa61b748a4e870981a9391aed1e094955e6b8f))
* **studio:** 改善 SSH 工作树检出失败提示 ([#598](https://github.com/ZR233/anywork/issues/598)) ([376341f](https://github.com/ZR233/anywork/commit/376341f8d461099fa10873bc83f11d6ccdba7b51))


### Refactoring

* **studio:** 主智能体按需派发并负责工作树审查合入 ([#821](https://github.com/ZR233/anywork/issues/821)) ([f8a86ac](https://github.com/ZR233/anywork/commit/f8a86ac30f12a0c8c670be57450d8e0f6c24d66e))
* **studio:** 清理过时迁移栈并拆分 runtime 独立子域 crate ([#818](https://github.com/ZR233/anywork/issues/818)) ([1b56586](https://github.com/ZR233/anywork/commit/1b565860a0e47ea3079891945516cdf32b77950e))
* **studio:** 移除自定义扫描器并全量迁至类型化观察总线 ([#807](https://github.com/ZR233/anywork/issues/807)) ([7a41a0a](https://github.com/ZR233/anywork/commit/7a41a0ad030a6182b98e56d59bd8d42f66aaa3dc))

## [6.82.0](https://github.com/ZR233/anywork/compare/v6.81.0...v6.82.0) (2026-12-08)


### ⚠ BREAKING CHANGES

* **studio:** 移除 AgentSessionReadDetail/detail=full/throughSequence 与 v4 分页游标；Native/ACP 子智能体注入父模型上下文的 ThreadMessage.context 改为纯文本 [child_report]/[review_report] 格式（pl.studio.turn-report v3 规范 JSON 仍保留于 payload），read_agent_session 统一按 Schema 29 分层视图（boundary 默认 + workAfter/includeWork/includeHidden/turnId/callId/afterSeq/beforeSeq/eventId UTF-8 切片）且省略 target 时允许调用方查询自身历史。

### Bug Fixes

* **agent-runtime:** 以设计变化为界恢复计划确认 ([#809](https://github.com/ZR233/anywork/issues/809)) ([f093e38](https://github.com/ZR233/anywork/commit/f093e387d99222ca24cd55894f2074695b2944dc))
* **ci:** 修复 Rust 检查与回执断言失败 ([#813](https://github.com/ZR233/anywork/issues/813)) ([041b7c8](https://github.com/ZR233/anywork/commit/041b7c8265631001b8f03a209c8fd6b6ec389e00))
* **statistics:** 修复调用历史打开时遗漏 AGY 实测记录 ([#810](https://github.com/ZR233/anywork/issues/810)) ([1723255](https://github.com/ZR233/anywork/commit/1723255fd22da948ddca9cb94833cc52c19ef6c9))
* **studio:** compress pasted clipboard images ([#815](https://github.com/ZR233/anywork/issues/815)) ([0cfc7e4](https://github.com/ZR233/anywork/commit/0cfc7e4faba4c0108cf3fa92f515867115edf05d))
* **studio:** 修复唤醒注册器与子智能体派发时序导致的 turn 意外关闭 ([#816](https://github.com/ZR233/anywork/issues/816)) ([88264b5](https://github.com/ZR233/anywork/commit/88264b541de946081e60c7161b30915968a4cc1e))
* **studio:** 恢复飞书机器人旧会话 ([#812](https://github.com/ZR233/anywork/issues/812)) ([33d4f9e](https://github.com/ZR233/anywork/commit/33d4f9e02ade7e509f5418f7464f8a5b169402f2))
* **studio:** 重构 ACP 成员持久关闭状态机并修复断连恢复卡死 ([#817](https://github.com/ZR233/anywork/issues/817)) ([1562ab3](https://github.com/ZR233/anywork/commit/1562ab30f1259c55ef87d88f030b97036ac4ef04))


### Refactoring

* **studio:** 优化子智能体报告上下文与统一分层会话历史查询 ([#814](https://github.com/ZR233/anywork/issues/814)) ([12c325a](https://github.com/ZR233/anywork/commit/12c325a9ddfefd7ddded104807aa9ed90ca1f804))

## [6.81.0](https://github.com/ZR233/anywork/compare/v6.80.0...v6.81.0) (2026-12-07)


### Features

* **model:** 支持多价格表计费与 balanced 选模 ([#799](https://github.com/ZR233/anywork/issues/799)) ([0d6fc09](https://github.com/ZR233/anywork/commit/0d6fc098f7ff8efecb3bc2060e969bbea410bfd7))


### Bug Fixes

* **studio:** 统一会话停止、继续与插入生命周期 ([#801](https://github.com/ZR233/anywork/issues/801)) ([73f317d](https://github.com/ZR233/anywork/commit/73f317d76d255e80982602e1fd03e9e9ed6c39dd))


### Refactoring

* **studio:** 基于唤醒管理器重构异步等待并移除 wait_agent ([#808](https://github.com/ZR233/anywork/issues/808)) ([4ce781a](https://github.com/ZR233/anywork/commit/4ce781a8512bd0416adee7aa080e63e8851c09b3))
* **studio:** 重设计重连实时状态与主时间线历史展示 ([#800](https://github.com/ZR233/anywork/issues/800)) ([33ed522](https://github.com/ZR233/anywork/commit/33ed522501f8d70488b54f5a6181bb6300d43498))

## [6.80.0](https://github.com/ZR233/anywork/compare/v6.79.0...v6.80.0) (2026-12-07)


### Bug Fixes

* **model:** 提前触发 MiniMax 内置模型的自动压缩 ([#795](https://github.com/ZR233/anywork/issues/795)) ([5b2e8d8](https://github.com/ZR233/anywork/commit/5b2e8d8cca682781f095d6cbfe8e22ef210fcf6c))
* **studio:** ACP 宿主指令与状态块按变化、压缩与私有通道交付 ([#794](https://github.com/ZR233/anywork/issues/794)) ([7062632](https://github.com/ZR233/anywork/commit/70626326467901b34f55f826c2f81227a63a8a93))
* **studio:** 统一代码执行工作项展示 ([#797](https://github.com/ZR233/anywork/issues/797)) ([e2e2a80](https://github.com/ZR233/anywork/commit/e2e2a80eef2d92f6c2841536549458890ac7ad4c))


### Refactoring

* **agent-runtime:** 统一 agent 命令生命周期归属与命令查询工具 ([#798](https://github.com/ZR233/anywork/issues/798)) ([b1e36cf](https://github.com/ZR233/anywork/commit/b1e36cf2bcf70b42eb31ae280c06f302ad27781c))

## [6.79.0](https://github.com/ZR233/anywork/compare/v6.78.0...v6.79.0) (2026-12-06)


### ⚠ BREAKING CHANGES

* **studio:** 资源引用统一为 resourceId、bytes 和 mediaType，运行态不再读取旧 SHA 地址。显式存储维护自动升级 History、Current、附件目录与 ACP 回执，并保留原始文件和备份。

### Features

* **studio:** 为 ACP 会话复用宿主 MCP 与程序工具能力 ([#785](https://github.com/ZR233/anywork/issues/785)) ([56e53b5](https://github.com/ZR233/anywork/commit/56e53b5361697b0a700aabae8c1272ca636a2cfd))


### Bug Fixes

* **studio:** 修复锁定工作树阻塞会话永久删除 ([#786](https://github.com/ZR233/anywork/issues/786)) ([fb90aa0](https://github.com/ZR233/anywork/commit/fb90aa061ad1622f2732aeeac21841f681db37f7))
* **studio:** 对齐 Native 工具卡片与实际回执 ([#789](https://github.com/ZR233/anywork/issues/789)) ([6f566d0](https://github.com/ZR233/anywork/commit/6f566d036645af4df2d2d3242c801cf483dbe541))
* **studio:** 统一 UUIDv7 资源引用与读取授权 ([#792](https://github.com/ZR233/anywork/issues/792)) ([42af404](https://github.com/ZR233/anywork/commit/42af404d9af1f8541a7fa937b138c0ebb0fa43b5))


### Refactoring

* **studio:** 收敛工作流命令并完成运行时重构验收 ([#793](https://github.com/ZR233/anywork/issues/793)) ([c1d2987](https://github.com/ZR233/anywork/commit/c1d2987ac7bb49d45dda095f4cc5becb3d8bd6e6))
* **studio:** 缩小桌面启动切面并移除混合广播 ([#787](https://github.com/ZR233/anywork/issues/787)) ([2160b42](https://github.com/ZR233/anywork/commit/2160b42ff7b352cc789450a7fc6bea4a35eba20a))

## [6.78.0](https://github.com/ZR233/anywork/compare/v6.77.0...v6.78.0) (2026-12-06)


### ⚠ BREAKING CHANGES

* **studio:** 统一历史事件为 Schema 28 与资源引用存储 ([#783](https://github.com/ZR233/anywork/issues/783))

### Features

* **studio:** 费用直出金额、统计三分页与账号零跳动刷新 ([#780](https://github.com/ZR233/anywork/issues/780)) ([14eeaa2](https://github.com/ZR233/anywork/commit/14eeaa25e295d368468d3b4c577710d42d530580))


### Bug Fixes

* **agent-runtime:** unify native and acp prompts and tune delegation ([#784](https://github.com/ZR233/anywork/issues/784)) ([e8d15ab](https://github.com/ZR233/anywork/commit/e8d15ab53cb8576c036540c312e29a585d774428))
* **statistics:** 补全 AGY ACP 调用词元统计 ([#777](https://github.com/ZR233/anywork/issues/777)) ([b525e03](https://github.com/ZR233/anywork/commit/b525e03f7014401940e8149c2b25564fe28b6328))


### Refactoring

* **observation:** 从原所有者读取持久化与低频资源状态 ([#781](https://github.com/ZR233/anywork/issues/781)) ([689d0b8](https://github.com/ZR233/anywork/commit/689d0b8e8bd0aeab9a5f7aeaeb378644a1ffbd96))
* **observation:** 按线程的实际依赖更新展示状态 ([#779](https://github.com/ZR233/anywork/issues/779)) ([f186f1b](https://github.com/ZR233/anywork/commit/f186f1ba163bd3c8318aa9e7ed8297932774e9d8))
* **studio:** 从实际资源观察工具目录依赖 ([#776](https://github.com/ZR233/anywork/issues/776)) ([cab1905](https://github.com/ZR233/anywork/commit/cab1905699d9d66468fb27fc9f4d5969f4199901))
* **studio:** 统一历史事件为 Schema 28 与资源引用存储 ([#783](https://github.com/ZR233/anywork/issues/783)) ([caba7f9](https://github.com/ZR233/anywork/commit/caba7f94debbe366437c0a223335457d39159a83))

## [6.77.0](https://github.com/ZR233/anywork/compare/v6.76.0...v6.77.0) (2026-12-05)


### ⚠ BREAKING CHANGES

* **statistics:** 智能体统计快照增加已提交修订、Native 推理次数和缓存累计字段。严格解析统计快照的 HTTP 客户端须同步更新。
* **statistics:** 按需查询会话费用并移除全局展示副本 ([#772](https://github.com/ZR233/anywork/issues/772))
* **tools:** 工具列表只返回概要，完整声明通过详情读取。脚本错误回执与参数值采用统一结构，关闭子代理必须提供评价或显式免评。
* **timeline:** 按需读取历史时间线成员详情 ([#756](https://github.com/ZR233/anywork/issues/756))

### Bug Fixes

* **tools:** 统一工具契约并在关闭子代理时记录评价 ([#760](https://github.com/ZR233/anywork/issues/760)) ([c194554](https://github.com/ZR233/anywork/commit/c1945547e7bf0ee86e72ca80978a036e768dbec9))


### Performance

* **timeline:** 按需读取历史时间线成员详情 ([#756](https://github.com/ZR233/anywork/issues/756)) ([e988e63](https://github.com/ZR233/anywork/commit/e988e63e370908644834ff0c5ac7c05bb65e28bb))


### Refactoring

* **config:** 按需读取设置与模型目录 ([#774](https://github.com/ZR233/anywork/issues/774)) ([c4009a4](https://github.com/ZR233/anywork/commit/c4009a4497967c2d810c8a355a7d56135529e25e))
* **operations:** 收敛 ACP 任务收束与机器人凭据结算 ([#758](https://github.com/ZR233/anywork/issues/758)) ([e96da0b](https://github.com/ZR233/anywork/commit/e96da0b81d7ec94c626f402d3fd4a8667db98382))
* **projection:** 收敛统计装配与目录变更发布 ([#761](https://github.com/ZR233/anywork/issues/761)) ([1fe7034](https://github.com/ZR233/anywork/commit/1fe70343c4a1b7bced7ab68dd2336041dcbff3c2))
* **statistics:** 增量维护智能体与会话统计 ([#775](https://github.com/ZR233/anywork/issues/775)) ([3550737](https://github.com/ZR233/anywork/commit/3550737153705c3ac1420dda97a08450b7fbdebf))
* **statistics:** 按需查询会话费用并移除全局展示副本 ([#772](https://github.com/ZR233/anywork/issues/772)) ([9313e08](https://github.com/ZR233/anywork/commit/9313e0809561cac28f87dfca377aabb66b1e6c5e))
* **studio:** 精简会话导航、上下文和费用呈现 ([#765](https://github.com/ZR233/anywork/issues/765)) ([9f25623](https://github.com/ZR233/anywork/commit/9f25623ea831f561a37b972f0c034438e52da7c2))

## [6.76.0](https://github.com/ZR233/anywork/compare/v6.75.0...v6.76.0) (2026-12-05)


### ⚠ BREAKING CHANGES

* **billing:** 统一标准费用与实际费用双维计费，重构模型费率、统计账本及 GUI 布局 ([#753](https://github.com/ZR233/anywork/issues/753))
* **studio:** 收敛工作区工具装配、关闭流程与历史读取 ([#751](https://github.com/ZR233/anywork/issues/751))

### Features

* **lua:** 支持 run_code 具名原始参数、可空投影与子工具独立回执 ([#752](https://github.com/ZR233/anywork/issues/752)) ([89c7c2a](https://github.com/ZR233/anywork/commit/89c7c2a42db332e8e46a740941e8d82f3b8da0e2))
* **studio:** 统一飞书会话工具对 ACP 的运行时分发并支持 ACP 执行中停止并发送 ([#757](https://github.com/ZR233/anywork/issues/757)) ([3e7c62d](https://github.com/ZR233/anywork/commit/3e7c62dfa2c3bc0e159c9f8d2748006343b1d013))


### Refactoring

* **billing:** 统一标准费用与实际费用双维计费，重构模型费率、统计账本及 GUI 布局 ([#753](https://github.com/ZR233/anywork/issues/753)) ([4a2705c](https://github.com/ZR233/anywork/commit/4a2705cb63445f5ac9d5458815db20d4d2e0dca6))
* **config:** 统一配置文档提交与观察 ([#755](https://github.com/ZR233/anywork/issues/755)) ([e49b656](https://github.com/ZR233/anywork/commit/e49b6566fe3ed4a8cf1f007c49d42ae5909a9ecd))
* **conversation:** 收敛 Current、History 与时间线管线 ([#749](https://github.com/ZR233/anywork/issues/749)) ([dcf6948](https://github.com/ZR233/anywork/commit/dcf6948ddc8c160dfefff9dc7465dc9ea9e5d0df))
* **plan:** 自主规划与按需用户确认 ([#748](https://github.com/ZR233/anywork/issues/748)) ([d144ead](https://github.com/ZR233/anywork/commit/d144eadddf6316bb930f8347296f72045d6ffe26))
* **studio:** 收敛工作区工具装配、关闭流程与历史读取 ([#751](https://github.com/ZR233/anywork/issues/751)) ([fcf0b48](https://github.com/ZR233/anywork/commit/fcf0b488fc13dab577e5588fd7d82fb94b592060))

## [6.75.0](https://github.com/ZR233/anywork/compare/v6.74.0...v6.75.0) (2026-12-04)


### Bug Fixes

* **statistics:** 显示自托管 AGY 的模型汇总和调用记录 ([#741](https://github.com/ZR233/anywork/issues/741)) ([655ac8a](https://github.com/ZR233/anywork/commit/655ac8ae8afb526c98eebc17b1f7ad2881c4edae))
* **studio:** 在首发和删除时交接活动草稿 ([#744](https://github.com/ZR233/anywork/issues/744)) ([5feff62](https://github.com/ZR233/anywork/commit/5feff6293f4c8e2dbeec342b15fadd5c8a835e2b))


### Refactoring

* **lifecycle:** 统一后台任务的取消与真实 Join ([#745](https://github.com/ZR233/anywork/issues/745)) ([87f3b85](https://github.com/ZR233/anywork/commit/87f3b85957d83d53da6d21954552da70d2e211f9))
* **studio:** 建立 Runtime 源码基线并清理失效路径 ([#738](https://github.com/ZR233/anywork/issues/738)) ([7f5de37](https://github.com/ZR233/anywork/commit/7f5de37ceb17224ff72811e8d4f294b7c4406cf1))
* **studio:** 统一 Native 和 ACP 会话生命周期 ([#746](https://github.com/ZR233/anywork/issues/746)) ([d0e6f2c](https://github.com/ZR233/anywork/commit/d0e6f2cbaa155202de901caa9749350d41200a88))
* **studio:** 隔离旧格式迁移与当前存储读写 ([#742](https://github.com/ZR233/anywork/issues/742)) ([310ce73](https://github.com/ZR233/anywork/commit/310ce732654b1e0bd393ea9919c61416931881ab))

## [6.74.0](https://github.com/ZR233/anywork/compare/v6.73.0...v6.74.0) (2026-12-04)


### ⚠ BREAKING CHANGES

* **studio:** 统一新会话草稿与首次输入 ([#714](https://github.com/ZR233/anywork/issues/714))

### Features

* **studio:** 优化向用户提问组件及界面内容选中与复制体验 ([#725](https://github.com/ZR233/anywork/issues/725)) ([976654b](https://github.com/ZR233/anywork/commit/976654bd9a5c862b944ab5a1d0b90b5df4abb541))
* **studio:** 接入 MiniMax API 和 M Plan ([#723](https://github.com/ZR233/anywork/issues/723)) ([eef2314](https://github.com/ZR233/anywork/commit/eef231488d3a0cbb1539f4649e588a48e240d016))
* **studio:** 统一 ACP 与普通会话展开条目并迁移 run_code 原生代码块 ([#724](https://github.com/ZR233/anywork/issues/724)) ([27ae936](https://github.com/ZR233/anywork/commit/27ae936fb5ef5d2a84719abc2c63116321f0f028))


### Refactoring

* **studio:** 统一新会话草稿与首次输入 ([#714](https://github.com/ZR233/anywork/issues/714)) ([3c9d1a2](https://github.com/ZR233/anywork/commit/3c9d1a286395bb82506765c7e69b77b26ed7d538))

## [6.73.0](https://github.com/ZR233/anywork/compare/v6.72.0...v6.73.0) (2026-12-04)


### ⚠ BREAKING CHANGES

* **agent-runtime:** 统一 Native 与 ACP 的工具运行时 ([#717](https://github.com/ZR233/anywork/issues/717))

### Features

* **studio:** 统一 StudioMarkdown 并释放 gpt_markdown 原生代码块高亮与公式能力 ([#719](https://github.com/ZR233/anywork/issues/719)) ([b28b98b](https://github.com/ZR233/anywork/commit/b28b98bc47413eeaa32f1144fec073f3111ad3dd))


### Bug Fixes

* **statistics:** 在调用历史显示 AGY 报告的模型 ([#720](https://github.com/ZR233/anywork/issues/720)) ([627d98a](https://github.com/ZR233/anywork/commit/627d98a509d200679ae02169839409fd97fd85f5))
* **statistics:** 统一 ACP 上下文占用读取 ([#716](https://github.com/ZR233/anywork/issues/716)) ([871aeeb](https://github.com/ZR233/anywork/commit/871aeeb8304568c066965bb032e9995ee9fae346))
* **statistics:** 统一 ACP 和会话费用展示 ([#715](https://github.com/ZR233/anywork/issues/715)) ([980d4d9](https://github.com/ZR233/anywork/commit/980d4d9d34b401b47a4e56c973c79e35194faf9b))


### Refactoring

* **agent-runtime:** 统一 Native 与 ACP 的工具运行时 ([#717](https://github.com/ZR233/anywork/issues/717)) ([ca51093](https://github.com/ZR233/anywork/commit/ca5109303ab205881cbcf47a284b57f4b5470bd6))

## [6.72.0](https://github.com/ZR233/anywork/compare/v6.71.0...v6.72.0) (2026-12-03)


### Features

* **studio:** 优化系统基础提示词以增强工作过程可见播报 ([#708](https://github.com/ZR233/anywork/issues/708)) ([0cf790c](https://github.com/ZR233/anywork/commit/0cf790c071a1618eb98e96502149537874b6f00d))
* **studio:** 重构文件与图片交付卡片布局并支持 ACP 文件展示与主动交付 ([#713](https://github.com/ZR233/anywork/issues/713)) ([bdee6d8](https://github.com/ZR233/anywork/commit/bdee6d894953120f33185295571305829e9b1e5b))


### Bug Fixes

* **statistics:** 补齐智能体统计写入和 ACP 调用记录筛选 ([#711](https://github.com/ZR233/anywork/issues/711)) ([914ffe1](https://github.com/ZR233/anywork/commit/914ffe13991811a66b841f3cfd4cafa42d473419))


### Performance

* **test:** 优化 CI 常规测试时序并清理冗余数据结构单测 ([#712](https://github.com/ZR233/anywork/issues/712)) ([c634a0e](https://github.com/ZR233/anywork/commit/c634a0ebc23c2ed5415932e68768910c3d26303d))

## [6.71.0](https://github.com/ZR233/anywork/compare/v6.70.0...v6.71.0) (2026-12-03)


### ⚠ BREAKING CHANGES

* **code-mode:** 将 run_code 迁移到原始 Lua 源码 ([#702](https://github.com/ZR233/anywork/issues/702))

### Features

* **cli:** 简化 anywk 配置复用与临时直连 ([#706](https://github.com/ZR233/anywork/issues/706)) ([252140c](https://github.com/ZR233/anywork/commit/252140ce9ddac07e91af98a3584e099d85bc0415))


### Bug Fixes

* **studio:** 修复 ACP 宿主工具名称和展示 ([#707](https://github.com/ZR233/anywork/issues/707)) ([5973f0b](https://github.com/ZR233/anywork/commit/5973f0bc5b138a87eea121b3f3c702ddcdddeee9))
* **studio:** 修复 Native 计划确认自动取消 ([#699](https://github.com/ZR233/anywork/issues/699)) ([bf1dd80](https://github.com/ZR233/anywork/commit/bf1dd808fcb72c0baecbc0a6a400ef8e6e304445))


### Refactoring

* **code-mode:** 将 run_code 迁移到原始 Lua 源码 ([#702](https://github.com/ZR233/anywork/issues/702)) ([64cf90d](https://github.com/ZR233/anywork/commit/64cf90d3dcd236ac153aadfa0328f364190c7f4d))
* **studio:** 重构输入框与用户消息气泡附件展示并补齐 ACP 新建会话附件能力 ([#704](https://github.com/ZR233/anywork/issues/704)) ([21ae4c3](https://github.com/ZR233/anywork/commit/21ae4c30592150a2a2f5a8ff08ae9c8ad1da7bd1))

## [6.70.0](https://github.com/ZR233/anywork/compare/v6.69.0...v6.70.0) (2026-12-03)


### Bug Fixes

* **model:** 停止注入在线模型目录提供的基础提示词 ([#696](https://github.com/ZR233/anywork/issues/696)) ([9bbd522](https://github.com/ZR233/anywork/commit/9bbd5223ecab5144e840d9e7c393f7058caf36b0))
* **studio:** 重构实时状态栏七态状态机并将后台任务迁入智能体详情栏 ([#700](https://github.com/ZR233/anywork/issues/700)) ([17e9958](https://github.com/ZR233/anywork/commit/17e995821fcb35adec9327d7fa99cd5f0ee3f109))


### Refactoring

* **statistics:** 以 Agent 为粒度统一统计服务 ([#693](https://github.com/ZR233/anywork/issues/693)) ([c9aef53](https://github.com/ZR233/anywork/commit/c9aef530499e7d599fdea0a0548cb55f7744325a))

## [6.69.0](https://github.com/ZR233/anywork/compare/v6.68.0...v6.69.0) (2026-12-02)


### ⚠ BREAKING CHANGES

* **agent-runtime:** 统一 Native 执行与进程生命周期 ([#694](https://github.com/ZR233/anywork/issues/694))

### Refactoring

* **agent-runtime:** 统一 Native 执行与进程生命周期 ([#694](https://github.com/ZR233/anywork/issues/694)) ([3602a02](https://github.com/ZR233/anywork/commit/3602a027c60e7e6c68dbd78236ac94bb04d9b443))

## [6.68.0](https://github.com/ZR233/anywork/compare/v6.67.0...v6.68.0) (2026-12-02)


### Bug Fixes

* **model:** 重试 OpenAI 与兼容端点的 HTTP 502 ([#691](https://github.com/ZR233/anywork/issues/691)) ([67dae88](https://github.com/ZR233/anywork/commit/67dae888398122cf9102723d9c912c77c41d9205))

## [6.67.0](https://github.com/ZR233/anywork/compare/v6.66.0...v6.67.0) (2026-12-02)


### ⚠ BREAKING CHANGES

* **studio:** 移除旧的前置附件草稿生命周期接口与旧 ModelRuntime::bind 附件 shim，并将 pl-remote-helper 线协议升级至 v3（EXECUTOR_WIRE_VERSION = 3）。

### Features

* **studio:** 会话状态栏新增智能体信息入口与右侧详情页 ([#683](https://github.com/ZR233/anywork/issues/683)) ([91c37e9](https://github.com/ZR233/anywork/commit/91c37e95178269532c616b53f068d45d7cd0033a))
* **studio:** 让 ACP Host MCP 工具调用可查询和恢复 ([#679](https://github.com/ZR233/anywork/issues/679)) ([3983e0f](https://github.com/ZR233/anywork/commit/3983e0f26d081f70aafcb700c342f533298f4a88))


### Bug Fixes

* **any-agent:** 等待并行工具的存储额度 ([#684](https://github.com/ZR233/anywork/issues/684)) ([cb2ebca](https://github.com/ZR233/anywork/commit/cb2ebca71504c7f22306188427b7dfd1bfe240e1))


### Refactoring

* **studio:** 统一附件引用优先投递架构与双向断点续传传输工具 ([#688](https://github.com/ZR233/anywork/issues/688)) ([3f79713](https://github.com/ZR233/anywork/commit/3f79713bf8ac138ae1281afcc2b69c97e39a7248))
* **tools:** 收敛 MCP 执行绑定并整理命令与代码执行工具 ([#689](https://github.com/ZR233/anywork/issues/689)) ([cc9423f](https://github.com/ZR233/anywork/commit/cc9423feb38b12a95804335eeff020aa61c74205))

## [6.66.0](https://github.com/ZR233/anywork/compare/v6.65.0...v6.66.0) (2026-12-02)


### ⚠ BREAKING CHANGES

* **studio:** 按 Zed ACP v1 展示与恢复会话历史 ([#677](https://github.com/ZR233/anywork/issues/677))

### Features

* **any-agent:** 开放宿主模型更新、准入与取消接口 ([#681](https://github.com/ZR233/anywork/issues/681)) ([c8b006a](https://github.com/ZR233/anywork/commit/c8b006ada69165ae80aba10085bb4efca07c61ca))


### Bug Fixes

* **studio:** 按 Zed ACP v1 展示与恢复会话历史 ([#677](https://github.com/ZR233/anywork/issues/677)) ([66d1a50](https://github.com/ZR233/anywork/commit/66d1a508e1069620bbc38dc9efc5b5b8d0dd1e38))
* **studio:** 移除实时状态栏下方的后台命令行 ([#678](https://github.com/ZR233/anywork/issues/678)) ([05840b8](https://github.com/ZR233/anywork/commit/05840b8c55dff430adafe67fb5c80d16fa11660e))

## [6.65.0](https://github.com/ZR233/anywork/compare/v6.64.0...v6.65.0) (2026-12-01)


### ⚠ BREAKING CHANGES

* **agent:** Replace pl-core, pl-agent-loop, and pl-trace with any-agent for Rust execution. Model protocol contracts move to pl-model-types. Studio owns its timeline and retains its explicit legacy import.

### Features

* **agent:** 提供空白 Agent SDK 并统一原生执行入口 ([#667](https://github.com/ZR233/anywork/issues/667)) ([67a900e](https://github.com/ZR233/anywork/commit/67a900ef26cf7ea5ed60aaf9d467dc14f8607a2c))
* **studio:** 支持 SSH 会话的宿主与工作区执行域 ([#675](https://github.com/ZR233/anywork/issues/675)) ([53a0610](https://github.com/ZR233/anywork/commit/53a0610ff520ec811cb1c4c0448e5250d50419f2))
* **studio:** 支持删除本地机器人配置 ([#673](https://github.com/ZR233/anywork/issues/673)) ([20a6084](https://github.com/ZR233/anywork/commit/20a608448481f79e4fe1536821f8730d3b0c1f62))


### Bug Fixes

* **studio:** 恢复 ACP 会话并按需加载历史 ([#676](https://github.com/ZR233/anywork/issues/676)) ([157f095](https://github.com/ZR233/anywork/commit/157f0950b8bd673987072e0157ef1e0b8c72a911))

## [6.64.0](https://github.com/ZR233/anywork/compare/v6.63.0...v6.64.0) (2026-12-01)


### Features

* **studio:** 接入 Antigravity ACP 实测词元速度 ([#668](https://github.com/ZR233/anywork/issues/668)) ([1dc7110](https://github.com/ZR233/anywork/commit/1dc7110a6785cd3669f2628bbc0df93e0aa1f671))


### Bug Fixes

* **studio:** 修复实时状态栏展开后不显示读图结果 ([#671](https://github.com/ZR233/anywork/issues/671)) ([13e0438](https://github.com/ZR233/anywork/commit/13e0438efa0738f755169de323e3aa0c191a68a5))
* **studio:** 对齐 Antigravity 账号卡片并添加品牌标识 ([#669](https://github.com/ZR233/anywork/issues/669)) ([d31f8a0](https://github.com/ZR233/anywork/commit/d31f8a02aacb5c3f6629314e1473e4246be69ca9))

## [6.63.0](https://github.com/ZR233/anywork/compare/v6.62.0...v6.63.0) (2026-12-01)


### Features

* **studio:** 普通与 ACP 主代理共用架构和委派职责 ([#660](https://github.com/ZR233/anywork/issues/660)) ([96667be](https://github.com/ZR233/anywork/commit/96667becbdc8700d7548b63b2ad0a33313b3628b))
* **studio:** 统一普通与 ACP 会话工作区及运行状态 ([#665](https://github.com/ZR233/anywork/issues/665)) ([c232211](https://github.com/ZR233/anywork/commit/c23221198d3d0a6c8bbc916ed75bd57b92a0a880))


### Bug Fixes

* **studio:** 稳定时间线文件卡片的交接与更新 ([#663](https://github.com/ZR233/anywork/issues/663)) ([f5d75d2](https://github.com/ZR233/anywork/commit/f5d75d21c2f3fd2769da5a2e9201a7a429558227))


### Refactoring

* **studio:** 重构飞书机器人设置页面与官方配置流程 ([#661](https://github.com/ZR233/anywork/issues/661)) ([2bc55b7](https://github.com/ZR233/anywork/commit/2bc55b75fe99f23b38aba7e0afde386c803f1325))

## [6.62.0](https://github.com/ZR233/anywork/compare/v6.61.0...v6.62.0) (2026-11-30)


### ⚠ BREAKING CHANGES

* **studio:** 抽离原生 Agent 基座和独立机器人连接器 ([#650](https://github.com/ZR233/anywork/issues/650))

### Bug Fixes

* **studio:** 恢复图片和文件展示工具调用 ([#652](https://github.com/ZR233/anywork/issues/652)) ([22c2546](https://github.com/ZR233/anywork/commit/22c25468f67d1b051888b68d536f3a6c0f9bc320))


### Refactoring

* **studio:** 抽离原生 Agent 基座和独立机器人连接器 ([#650](https://github.com/ZR233/anywork/issues/650)) ([1913344](https://github.com/ZR233/anywork/commit/19133448c715ba6cb4465e92201d345b14993df3))

## [6.61.0](https://github.com/ZR233/anywork/compare/v6.60.0...v6.61.0) (2026-11-30)


### Features

* **studio:** 支持在会话输入框粘贴文件和图片 ([#644](https://github.com/ZR233/anywork/issues/644)) ([08f0617](https://github.com/ZR233/anywork/commit/08f0617bd54f8861ea570a2108b33a06a484f0d9))


### Bug Fixes

* **studio:** 修复 ACP 工作流与子代理工具接入 ([#648](https://github.com/ZR233/anywork/issues/648)) ([a06422d](https://github.com/ZR233/anywork/commit/a06422d039e44f81dcea278ab210db29b345f67a))
* **studio:** 在右侧边栏阅读历史计划 ([#647](https://github.com/ZR233/anywork/issues/647)) ([1c7eef6](https://github.com/ZR233/anywork/commit/1c7eef62237d5ba0f18491fba4df2d907102546a))
* **tools:** 明确 Code Mode 并行编排与结果筛选契约 ([#645](https://github.com/ZR233/anywork/issues/645)) ([384704b](https://github.com/ZR233/anywork/commit/384704b0da7597225f332f9557d90c335e07a626))


### Refactoring

* **studio:** 解耦会话历史、调用统计与实时状态 ([#643](https://github.com/ZR233/anywork/issues/643)) ([ebce763](https://github.com/ZR233/anywork/commit/ebce763668b26572056450f22fbdd3e93f78108b))

## [6.60.0](https://github.com/ZR233/anywork/compare/v6.59.0...v6.60.0) (2026-11-30)


### Bug Fixes

* **studio:** 按 Windows 显卡选择 Flutter 渲染后端 ([#638](https://github.com/ZR233/anywork/issues/638)) ([01528f4](https://github.com/ZR233/anywork/commit/01528f439c8200f69cd183585608c2f3a2e91fea))
* **studio:** 精简已读图片展开显示 ([#641](https://github.com/ZR233/anywork/issues/641)) ([4b3e9eb](https://github.com/ZR233/anywork/commit/4b3e9eb7314076c8c6a035155582ba865a168793))


### Performance

* **studio:** 按需提供工具说明并精简单代理首轮请求 ([#639](https://github.com/ZR233/anywork/issues/639)) ([c1daf9d](https://github.com/ZR233/anywork/commit/c1daf9d6a452a080e937afe78b71cca642afe24e))

## [6.59.0](https://github.com/ZR233/anywork/compare/v6.58.0...v6.59.0) (2026-11-30)


### ⚠ BREAKING CHANGES

* **agent-loop:** 解耦工具声明、等待与曝光 ([#635](https://github.com/ZR233/anywork/issues/635))

### Bug Fixes

* **model:** 保留 Gemini 断流重试与终止诊断 ([#633](https://github.com/ZR233/anywork/issues/633)) ([91ebf28](https://github.com/ZR233/anywork/commit/91ebf28e7324965c4de15ef5ec73bf7a2353f2a2))
* **studio:** 合并工作时间线的重复工具展示 ([#636](https://github.com/ZR233/anywork/issues/636)) ([bb526e2](https://github.com/ZR233/anywork/commit/bb526e216cbeb2f937f91d80fe3593aca370806a))


### Refactoring

* **agent-loop:** 解耦工具声明、等待与曝光 ([#635](https://github.com/ZR233/anywork/issues/635)) ([dbd4ee6](https://github.com/ZR233/anywork/commit/dbd4ee6a6297d5172c1bc6f21eb331607215be59))
* **studio:** 统一时间线计划与用户问答状态卡片风格 ([#637](https://github.com/ZR233/anywork/issues/637)) ([5de154e](https://github.com/ZR233/anywork/commit/5de154e2482011b74c2f42501282607fed377914))

## [6.58.0](https://github.com/ZR233/anywork/compare/v6.57.0...v6.58.0) (2026-11-29)


### Features

* **agent-loop:** 支持可打断批次等待并拆分执行与观测 ([#627](https://github.com/ZR233/anywork/issues/627)) ([1fd4d45](https://github.com/ZR233/anywork/commit/1fd4d4557175acb2b10da47c9823ed559450e71b))


### Bug Fixes

* **studio:** 修复 Windows 应用内更新的安装交接 ([#626](https://github.com/ZR233/anywork/issues/626)) ([b86be4c](https://github.com/ZR233/anywork/commit/b86be4c54018b99fe6b3c0fdb0b7de9b470f254e))


### Refactoring

* **tools:** 外部 MCP Lua JSON 透传与工具上下文效率优化 ([#630](https://github.com/ZR233/anywork/issues/630)) ([09c7f69](https://github.com/ZR233/anywork/commit/09c7f695458361e63da6c76e1e06a18bdf301ef0))

## [6.57.0](https://github.com/ZR233/anywork/compare/v6.56.0...v6.57.0) (2026-11-27)


### ⚠ BREAKING CHANGES

* **agent-runtime:** 移除旧工具 payload 结果信封及正文反解析。Lua 直接消费作者值，命令 stdout/stderr 改为字符串；旧保存结构只在具名迁移边界转换。

### Bug Fixes

* **studio:** 修复子智能体关闭状态机与旧会话迁移 ([#621](https://github.com/ZR233/anywork/issues/621)) ([869d968](https://github.com/ZR233/anywork/commit/869d9689e216d5fb60dcb220dc3ddb586501c47f))


### Refactoring

* **agent-runtime:** 统一工具结果与可靠原件契约 ([#622](https://github.com/ZR233/anywork/issues/622)) ([afdf020](https://github.com/ZR233/anywork/commit/afdf0206f71220235597240b079372de7cefc50a))

## [6.56.0](https://github.com/ZR233/anywork/compare/v6.55.0...v6.56.0) (2026-11-27)


### Bug Fixes

* **studio:** 优化主代理职责、沟通与文件交接 ([#619](https://github.com/ZR233/anywork/issues/619)) ([518e55d](https://github.com/ZR233/anywork/commit/518e55df8c72957d019851a81d23dff8d6e93bbc))
* **studio:** 修复思考摘要叠加并统一工作组成员注册分派组件 ([#620](https://github.com/ZR233/anywork/issues/620)) ([0ba3c60](https://github.com/ZR233/anywork/commit/0ba3c6016bd195524e7bdf8866ed08dae5d0eb6c))
* **studio:** 移除时间线重复悬浮提示 ([#616](https://github.com/ZR233/anywork/issues/616)) ([e2c9350](https://github.com/ZR233/anywork/commit/e2c93502122b81785f5a7db013927bc80092dee5))

## [6.55.0](https://github.com/ZR233/anywork/compare/v6.54.0...v6.55.0) (2026-11-26)


### Bug Fixes

* **studio:** 修复旧会话计划读取与模型请求恢复 ([#615](https://github.com/ZR233/anywork/issues/615)) ([2781ce6](https://github.com/ZR233/anywork/commit/2781ce6ead711c2b6bb17ec72e591cbbc2587fee))


### Refactoring

* **studio:** 重构实时状态栏单一状态机与展示架构 ([#609](https://github.com/ZR233/anywork/issues/609)) ([d614486](https://github.com/ZR233/anywork/commit/d61448689eedff6192534fdf83c0f8e484eb393b))
* **thread:** 重构线程循环与纯立即消息软抢占机制 ([#611](https://github.com/ZR233/anywork/issues/611)) ([b149954](https://github.com/ZR233/anywork/commit/b1499548a6627f46ecc1da1594fbe1956b27937f))

## [6.54.0](https://github.com/ZR233/anywork/compare/v6.53.0...v6.54.0) (2026-11-26)


### Bug Fixes

* **studio:** 修复 6.52 会话历史升级后无法打开 ([#607](https://github.com/ZR233/anywork/issues/607)) ([b21c33a](https://github.com/ZR233/anywork/commit/b21c33a5ddeba76e8cd12dea50d297973c833525))

## [6.53.0](https://github.com/ZR233/anywork/compare/v6.52.0...v6.53.0) (2026-11-26)


### ⚠ BREAKING CHANGES

* **studio:** 移除 `pl-core` 双套 `ColdStore`/checkpoint 路径与 `pl-studio-runtime` 旧双套 `CurrentReader`/`HistoryReader` 读实现；后续 M4–M6 将完成 FRB 单句柄、`anywork_client` 与 Flutter Flyer Chat UI 迁移。
* **studio:** request_user_input 的普通题始终接受自定义文本。调用方须移除 isOther，options 继续提供可多选的建议。
* **model:** Adapter 必须注册 error_policy，自定义 WireStreamDecoder 接收 StreamFrameContext、交付完整 ProviderFailure，并在 Usage 事件中明确 terminal。旧错误分类入口、临时 PureError 别名和有损 CompletionFailure 转换已移除；调用方须使用类型化失败与显式领域映射。Studio 产品 JSON 的等待毫秒改为十进制字符串，内部协议数值及 FRB u64 保持原类型；旧持久化载荷通过正式版本迁移升级。 FileUploadService 的单次上传失败改为 FileUploadFailure，必须明确区分 Rejected 与 Unknown，不能从错误的暂时性质推导提交结果。持久辅助模型调用必须交付每次结算并等待所属保存确认。 持久辅助调用通过 ThreadHandle::begin_auxiliary_model_call 取得 ModelSettlementPort，再由 ModelTurnOptions/ModelInvocationContext::with_settlement_port 绑定。独立内存调用使用显式 in_memory 入口；无真实 Turn 的来源使用 None。自定义 HistorySink 实现 read_saved_model_settlement 与 confirm_model_settlement，分别核验已提交原件和等待原 effect 保存；删除旧辅助扩展结算和终态补账入口。 会话费用快照新增必填 hasIncompleteUsage，调用方须分别传递用量不完整、无价格和统计未追平状态。旧统计摘要与保存的模型流仅在正式维护入口转换，普通读取只接受当前契约。

### Bug Fixes

* **ci:** repair Linux Flutter checks ([#599](https://github.com/ZR233/anywork/issues/599)) ([c67af41](https://github.com/ZR233/anywork/commit/c67af41bf722a9e695185de4cf14f194fd206790))
* **model:** 统一供应商失败恢复与逐次用量保存 ([#593](https://github.com/ZR233/anywork/issues/593)) ([fce5154](https://github.com/ZR233/anywork/commit/fce5154c383151b9e6f659299a807f36b2880584))
* **studio:** 优化自动选模的成本判断与提示词范围 ([#597](https://github.com/ZR233/anywork/issues/597)) ([9445c81](https://github.com/ZR233/anywork/commit/9445c81dedc77540ea5c42b76f36ae8e578877f2))
* **studio:** 修复 ACP 工作区文本和图片读取 ([#606](https://github.com/ZR233/anywork/issues/606)) ([8ea8267](https://github.com/ZR233/anywork/commit/8ea8267bba1025d014c7aed799d702d5642b0cd1))
* **studio:** 修复统计页正常关闭被误报为失败 ([#602](https://github.com/ZR233/anywork/issues/602)) ([505b908](https://github.com/ZR233/anywork/commit/505b9087a4a20fb4e9440605d60ca58a3a8cec43))
* **studio:** 恢复提问界面的自定义回答 ([#604](https://github.com/ZR233/anywork/issues/604)) ([efebdb2](https://github.com/ZR233/anywork/commit/efebdb23e288a3cd06b7e17f81373cb94c3f2207))


### Refactoring

* **studio:** 完成 Flutter 全模块审查与质量清理 ([#596](https://github.com/ZR233/anywork/issues/596)) ([cc0e332](https://github.com/ZR233/anywork/commit/cc0e332f36ae37b4413246ba1d0a658937fd1bff))
* **studio:** 重构 Native 时间线、串行线程主循环与 Flyer Chat 增量接入 ([#601](https://github.com/ZR233/anywork/issues/601)) ([cfd126d](https://github.com/ZR233/anywork/commit/cfd126daa753659f21f043c6f77100b08db9c331))

## [6.52.0](https://github.com/ZR233/anywork/compare/v6.51.0...v6.52.0) (2026-11-25)


### ⚠ BREAKING CHANGES

* **studio:** 统一边界事件与连接状态持久化并优化历史库索引及实时内存态 ([#585](https://github.com/ZR233/anywork/issues/585))

### Features

* **studio:** 统计页分页展示并改为手动刷新 ([#595](https://github.com/ZR233/anywork/issues/595)) ([20d39d5](https://github.com/ZR233/anywork/commit/20d39d5a6373045682c2418ca0a8815fb0f61893))


### Bug Fixes

* **model:** 修正 Gemini 协议语义、重试计量与请求体积 ([#592](https://github.com/ZR233/anywork/issues/592)) ([5e90f49](https://github.com/ZR233/anywork/commit/5e90f4922f91c86255d3f369bb6b7428108823c7))
* **studio:** 修复账户与模型菜单供应商图标缺失 ([#594](https://github.com/ZR233/anywork/issues/594)) ([ea8bf60](https://github.com/ZR233/anywork/commit/ea8bf6038b6fd2bf5ca6266bfae3fc834d6189f7))
* **studio:** 随任务清理工具预览并恢复残留保存态 ([#591](https://github.com/ZR233/anywork/issues/591)) ([3db5e10](https://github.com/ZR233/anywork/commit/3db5e10d03db6a13bcc44b37d37555bcaf80e2c7))


### Refactoring

* **studio:** 统一边界事件与连接状态持久化并优化历史库索引及实时内存态 ([#585](https://github.com/ZR233/anywork/issues/585)) ([e802d06](https://github.com/ZR233/anywork/commit/e802d066a128ee696ab3d16914f026864ec80711))

## [6.51.0](https://github.com/ZR233/anywork/compare/v6.50.0...v6.51.0) (2026-11-25)


### ⚠ BREAKING CHANGES

* **studio:** 收口运行时协议、历史迁移与测试 ([#576](https://github.com/ZR233/anywork/issues/576))

### Bug Fixes

* **model:** 修复 Gemini 工具调用就绪与回放契约 ([#586](https://github.com/ZR233/anywork/issues/586)) ([0c362dc](https://github.com/ZR233/anywork/commit/0c362dca11a663706790edec95f5f25b15cdd273))
* **studio:** 修复 ACP 会话布局并交由 Flyer 管理滚动 ([#580](https://github.com/ZR233/anywork/issues/580)) ([15133b1](https://github.com/ZR233/anywork/commit/15133b1cb33360d809abae08fbc4c1265d43e35a))
* **studio:** 修复多轮及后台任务子智能体最终评价失败 ([#577](https://github.com/ZR233/anywork/issues/577)) ([f321598](https://github.com/ZR233/anywork/commit/f321598e1e5147a794984ee7b584330ea80bea10))
* **studio:** 修复工具目录刷新取消后的恢复误报 ([#581](https://github.com/ZR233/anywork/issues/581)) ([ecdbbb7](https://github.com/ZR233/anywork/commit/ecdbbb746aacd328728aae23a15b305121178271))
* **studio:** 平衡分派适量探索缺少评价的模型 ([#582](https://github.com/ZR233/anywork/issues/582)) ([89087f9](https://github.com/ZR233/anywork/commit/89087f9eb777889e87126524fcacb36320a4f917))
* **studio:** 整理普通会话底部状态栏与详情弹层 ([#587](https://github.com/ZR233/anywork/issues/587)) ([f95caf6](https://github.com/ZR233/anywork/commit/f95caf6d42e95a03d4df74d51494e18fd6e5bf3f))


### Refactoring

* **studio:** 拆分运行时模块并优化会话目录更新 ([#579](https://github.com/ZR233/anywork/issues/579)) ([5c05040](https://github.com/ZR233/anywork/commit/5c05040aa6888456d0723288568767359acb9722))
* **studio:** 收口运行时协议、历史迁移与测试 ([#576](https://github.com/ZR233/anywork/issues/576)) ([c67a333](https://github.com/ZR233/anywork/commit/c67a33385dd3500287b036431db9dc8c2ac0a6de))

## [6.50.0](https://github.com/ZR233/anywork/compare/v6.49.0...v6.50.0) (2026-11-24)


### Features

* **studio:** 优化自动工作流各阶段提示词并强化计划与审查契约 ([#572](https://github.com/ZR233/anywork/issues/572)) ([65aac66](https://github.com/ZR233/anywork/commit/65aac66d10583bd1189ef2fcca0e61747fcbae31))


### Bug Fixes

* **ci:** 提高 Studio 工作树续接与 MCP 启动测试的确定性 ([#569](https://github.com/ZR233/anywork/issues/569)) ([bb3b3ae](https://github.com/ZR233/anywork/commit/bb3b3ae08aeebd3d15c4c4262e096eace0b32f6d))
* **studio:** 升级受管 Antigravity 最低版本至 1.5.2 并修复 ACP Host MCP 自动批准 ([#566](https://github.com/ZR233/anywork/issues/566)) ([b895b5c](https://github.com/ZR233/anywork/commit/b895b5cfa3b0b1f9bbc167229362c5a8006a8dab))
* **studio:** 按在线目录排序并解析模型默认启用状态 ([#573](https://github.com/ZR233/anywork/issues/573)) ([4dab3b2](https://github.com/ZR233/anywork/commit/4dab3b2c6e143aa45e4ae2b5a76628e209ba2801))
* **studio:** 支持运行中切换模型并续接会话 ([#565](https://github.com/ZR233/anywork/issues/565)) ([4a93a6c](https://github.com/ZR233/anywork/commit/4a93a6c1e8724de9b97b487043179037da9ddf0b))
* **studio:** 统一会话模型选择菜单 ([#564](https://github.com/ZR233/anywork/issues/564)) ([caa33e0](https://github.com/ZR233/anywork/commit/caa33e012a31a502c414be77829f63921f680d1d))
* **studio:** 隔离实时工作组成员更新并稳定重连提示 ([#574](https://github.com/ZR233/anywork/issues/574)) ([06cfb0e](https://github.com/ZR233/anywork/commit/06cfb0ed66f7465aff1e0ca537c621e59db68879))


### Refactoring

* **model:** 清理 Gemini 内置目录为 Gemini 4 系列并补齐官网定价 ([#562](https://github.com/ZR233/anywork/issues/562)) ([f97d443](https://github.com/ZR233/anywork/commit/f97d443070b971a11c657bcdfa8a8b20b9caa52f))
* **studio:** 清理 FRB bridge 与 runtime 遗留接口及冗余逻辑 ([#560](https://github.com/ZR233/anywork/issues/560)) ([6ff7bab](https://github.com/ZR233/anywork/commit/6ff7babe0359cca0e3d702dd55160a3153ffec13))
* **studio:** 统一 Native 与 ACP 会话右侧可收缩边栏与布局 ([#567](https://github.com/ZR233/anywork/issues/567)) ([4299ee2](https://github.com/ZR233/anywork/commit/4299ee2ce0008d321e220a5e91255b9667d4c7d4))

## [6.49.0](https://github.com/ZR233/anywork/compare/v6.48.0...v6.49.0) (2026-11-24)


### ⚠ BREAKING CHANGES

* **studio:** 内置工作模式仅保留 mode.auto，移除 mode.simple 与 mode.task。

### Features

* **model:** 新增原生 Gemini REST 协议支持并拆分协议公共层 ([#551](https://github.com/ZR233/anywork/issues/551)) ([ea7a8f9](https://github.com/ZR233/anywork/commit/ea7a8f9b301f7c30e64f15a0c8da8d0c5d5c4c6e))
* **studio:** 优化 ACP 会话的 Diff、斜杠命令、计划栏与消息交互 ([#553](https://github.com/ZR233/anywork/issues/553)) ([dd4f0d7](https://github.com/ZR233/anywork/commit/dd4f0d7b90e4ce0203ca633dec937f32dcb3d59b))
* **studio:** 支持文件直显和按需下载 ([#547](https://github.com/ZR233/anywork/issues/547)) ([febb2f6](https://github.com/ZR233/anywork/commit/febb2f644a2a0e906f332723777dffbc4eec9ccb))


### Bug Fixes

* **studio:** 修复主智能体收尾时漏交子任务评价 ([#554](https://github.com/ZR233/anywork/issues/554)) ([9295b12](https://github.com/ZR233/anywork/commit/9295b12121920ec209a8414599fc0a989b8c8afd))
* **studio:** 归档和删除会话时立即切换并提示结果 ([#552](https://github.com/ZR233/anywork/issues/552)) ([9584a3c](https://github.com/ZR233/anywork/commit/9584a3c3b6f3606ca0385c0ceffed2c8b48045b8))
* **studio:** 按实际读写目标校验会话与配置更新 ([#550](https://github.com/ZR233/anywork/issues/550)) ([057d413](https://github.com/ZR233/anywork/commit/057d413bbeb310d59b20155bc1a3a37aa3911f8c))
* **studio:** 统一时间线的最新跟随 ([#555](https://github.com/ZR233/anywork/issues/555)) ([65ebe10](https://github.com/ZR233/anywork/commit/65ebe1004c1fec6e33a7b87ecb80e02f66d2d4b3))
* **studio:** 自动答复 ACP Host MCP 权限请求 ([#558](https://github.com/ZR233/anywork/issues/558)) ([dd3c680](https://github.com/ZR233/anywork/commit/dd3c6809736600bd9696dd14b5c453c26c7cf141))


### Refactoring

* **studio:** 重构时间线错误展示并直接呈现错误信息 ([#548](https://github.com/ZR233/anywork/issues/548)) ([6e2ff0c](https://github.com/ZR233/anywork/commit/6e2ff0c45bb21f7fbed11d5a37164e0272808eb7))
* **studio:** 重构自动工作流引擎、独立 Plan 工具与 ACP/状态栏工作流图 ([#556](https://github.com/ZR233/anywork/issues/556)) ([4b6ae43](https://github.com/ZR233/anywork/commit/4b6ae43521aaddf33c24aa2b466ac4d1801f86f9))

## [6.48.0](https://github.com/ZR233/anywork/compare/v6.47.0...v6.48.0) (2026-11-23)


### Features

* **tools:** show_files 去除展示文件大小限制 ([#546](https://github.com/ZR233/anywork/issues/546)) ([7e0cc5d](https://github.com/ZR233/anywork/commit/7e0cc5dc43a3588b36329245c2f49ede4d00f8f6))


### Bug Fixes

* **model:** 让会话速度档位跟随在线模型目录 ([#545](https://github.com/ZR233/anywork/issues/545)) ([bfe636a](https://github.com/ZR233/anywork/commit/bfe636a1fe93828fb0347c7ea514417cdfdd3dfb))
* **studio:** 修复实时状态栏流式输出时的卡顿 ([#541](https://github.com/ZR233/anywork/issues/541)) ([6b8407e](https://github.com/ZR233/anywork/commit/6b8407e25e663b6bdc84515d52fae36e6e217923))
* **studio:** 固定实时状态栏标题并移除展开进度条 ([#543](https://github.com/ZR233/anywork/issues/543)) ([aca31cf](https://github.com/ZR233/anywork/commit/aca31cf16b53f400a42789925f2f0ea3440e5fe2))
* **studio:** 跳过不受支持的受管 Antigravity 安装 ([#544](https://github.com/ZR233/anywork/issues/544)) ([4b53215](https://github.com/ZR233/anywork/commit/4b5321509c04517b63d83343debc76a31c7096cf))

## [6.47.0](https://github.com/ZR233/anywork/compare/v6.46.0...v6.47.0) (2026-11-23)


### Features

* **studio:** 增加 ACP 会话内存信息快照与状态栏独立悬停弹层 ([#534](https://github.com/ZR233/anywork/issues/534)) ([17f6a8b](https://github.com/ZR233/anywork/commit/17f6a8b5d3445782e0fef6e31fb3b312548ccf37))
* **studio:** 按请求速度档位拆分 GPT 性能统计 ([#535](https://github.com/ZR233/anywork/issues/535)) ([b7cc447](https://github.com/ZR233/anywork/commit/b7cc44755d05a27234749a7337fbd6dd17462ade))
* **studio:** 支持受管 Antigravity 大版本 1 升级并重构账户界面 ([#539](https://github.com/ZR233/anywork/issues/539)) ([41279be](https://github.com/ZR233/anywork/commit/41279be5ddcaf072fd2b5b17496356e3ae7b6067))


### Refactoring

* **model:** 统一兼容模型目录、能力和压缩阈值 ([#538](https://github.com/ZR233/anywork/issues/538)) ([e2a375a](https://github.com/ZR233/anywork/commit/e2a375a84b679e71927765a2d821c15aa710a973))
* **studio:** ACP 工具与过程分组复用普通会话时间线组件 ([#540](https://github.com/ZR233/anywork/issues/540)) ([f44de77](https://github.com/ZR233/anywork/commit/f44de770813088660e19761ed6b72f076d35b0cd))
* **studio:** 以状态机重构实时状态栏并复用工作组组件 ([#536](https://github.com/ZR233/anywork/issues/536)) ([60e7ec8](https://github.com/ZR233/anywork/commit/60e7ec8692df2aafd87154cd76db4cae1d2958a2))

## [6.46.0](https://github.com/ZR233/anywork/compare/v6.45.0...v6.46.0) (2026-11-23)


### ⚠ BREAKING CHANGES

* **studio:** ACP 草稿提交 HTTP 请求体现在要求 target 和 firstPromptText；仅附件提交时传入空字符串。
* **studio:** 以插件化接口重构时间线工具项架构与国际化 ([#531](https://github.com/ZR233/anywork/issues/531))

### Features

* **studio:** 单例化 ACP 后台连接并按能力异步复用 ([#532](https://github.com/ZR233/anywork/issues/532)) ([f509646](https://github.com/ZR233/anywork/commit/f509646a9b91ab3fc75080f53f60aaf66a01cc46))
* **studio:** 支持 ChatGPT Fast 和 Ultrafast 档位 ([#530](https://github.com/ZR233/anywork/issues/530)) ([add45fc](https://github.com/ZR233/anywork/commit/add45fccea5a12bdfb8558cc678f99c008b6a015))


### Bug Fixes

* **studio:** 工作组成员保持单行并移除思考复制按钮 ([#528](https://github.com/ZR233/anywork/issues/528)) ([4dd3b7b](https://github.com/ZR233/anywork/commit/4dd3b7bc0f2a59c7c916d84a6102406c93fda253))
* **studio:** 显示 ACP 服务端会话标题 ([#529](https://github.com/ZR233/anywork/issues/529)) ([b7f4b1a](https://github.com/ZR233/anywork/commit/b7f4b1a8b2a550cc0f62397f1fd59002e1b0a311))


### Refactoring

* **studio:** 以插件化接口重构时间线工具项架构与国际化 ([#531](https://github.com/ZR233/anywork/issues/531)) ([c77800d](https://github.com/ZR233/anywork/commit/c77800d909167bbffad56f2aa7b0e5f293d6f7eb))

## [6.45.0](https://github.com/ZR233/anywork/compare/v6.44.0...v6.45.0) (2026-11-23)


### ⚠ BREAKING CHANGES

* **studio:** History SQLite 存储升级至 schema 26，History 读取协议升级至 v2（以 Divider/WorkRange 与 `work_range_page` 取代旧 `Work`/`Member`/`groupPage` 接口）。

### Refactoring

* **studio:** 以 schema 26 原子事件重构历史存储与工作组读取 ([#526](https://github.com/ZR233/anywork/issues/526)) ([c373496](https://github.com/ZR233/anywork/commit/c37349619a6e9dc8069fb8a2384cf43409ce97e4))

## [6.44.0](https://github.com/ZR233/anywork/compare/v6.43.0...v6.44.0) (2026-11-18)


### ⚠ BREAKING CHANGES

* **agent-runtime:** ContinuationOperationView 移除 durable 字段；继续查询只观察当前 owner 的有界输入身份，NotFound 不再授权客户端自动重发。
* **studio:** ContinuationOperationView 移除 durable 字段；继续查询只观察当前 owner 的有界输入身份，NotFound 不再授权客户端自动重发。
* **model:** 拆分厂商协议与共享运行时 ([#517](https://github.com/ZR233/anywork/issues/517))
* **model:** 账号认证协议与身份类型迁至 pl-model-auth::chatgpt。移除厂商完成客户端、protocol_client 和旧 trace 发布接口；统一使用 ModelRuntime、模型绑定以及 Core 观测接口。
* **studio:** Host MCP Text/Grammar 输入统一使用 input 字符串载体，anywork_apply_patch 不再接受 patch 字段；共享工作区 Rust 作者使用 WorkspaceInvocation，移除旧 execute_workspace 转发接口。
* **studio:** Current 与 History 采用独立协议和读取句柄；旧 Timeline 读取协议随迁移删除。
* **studio:** 成员接口删除 window 和 DisplayMemberPage，改为 openDisplayMembers(reference, demand) 与 DisplayMemberBatch；仓库外 HTTP/SSE 和 SDK 消费者须同步升级请求与解码。
* **studio:** ACP 账户观察要求 connection 状态；pl-acp 的供应商额度动作迁移为宿主提供的 ProbeRequest。
* **protocol:** pl-protocol 移除了单一拥有者及 Studio/模型/工具细分领域导出，仓库外消费方需改为从对应领域拥有者 crate（pl-model、pl-tool、pl-studio-statistics、pl-studio-runtime）导入。
* **studio:** list_delegation_models removes limit, cursor and taskCategory; pricing, performance and evaluations move to details. Model callers must replace get_delegation_model with get_delegation_models and pass a models array. The UI single-detail read remains supported.
* **studio:** AgentDirectory 成员运行状态改为按 Native 与 ACP 区分的 activity 联合类型；HTTP 和 SDK 消费者需迁移至对应分支。

### Features

* **cli:** 接入本地 Harbor 评测并随桌面包分发 anywk ([#456](https://github.com/ZR233/anywork/issues/456)) ([e5e5fd2](https://github.com/ZR233/anywork/commit/e5e5fd208b7b053ee4d7cc0c611f6f7900a40f32))
* **lifecycle:** 新增作用域资源生命周期管理 ([#463](https://github.com/ZR233/anywork/issues/463)) ([7db7302](https://github.com/ZR233/anywork/commit/7db73029c7d11888a1114067f8686fe64e84660c))
* **model:** 支持 GPT-6.2 Astra 与 Sol ([#507](https://github.com/ZR233/anywork/issues/507)) ([3b1d5a3](https://github.com/ZR233/anywork/commit/3b1d5a31a60bc8f41aca472482e3aa8e6e582932))
* **studio:** 内置通用测试技能并统一测试开发规范 ([#495](https://github.com/ZR233/anywork/issues/495)) ([a0c6f74](https://github.com/ZR233/anywork/commit/a0c6f74d3baa883e7080e48533efd9b52d7d02ae))
* **studio:** 增加独立当前状态保存与暂停恢复 ([#475](https://github.com/ZR233/anywork/issues/475)) ([2d88cb0](https://github.com/ZR233/anywork/commit/2d88cb00bab4520e2a8067a2f6a75ef55bd1a040))
* **studio:** 增加独立追加历史及有界查询 ([#486](https://github.com/ZR233/anywork/issues/486)) ([1b1f5c8](https://github.com/ZR233/anywork/commit/1b1f5c88a7384dc1f4328fd21167abeb90d5f770))
* **studio:** 提前获取 ACP 配置并统一会话创建界面 ([#492](https://github.com/ZR233/anywork/issues/492)) ([6417c3f](https://github.com/ZR233/anywork/commit/6417c3f2399a47aef817afb4aaa02c82f760e2c8))
* **studio:** 统一 ACP 账户后台实例与自动重连 ([#497](https://github.com/ZR233/anywork/issues/497)) ([f823a2e](https://github.com/ZR233/anywork/commit/f823a2eb13d434211dd11569682b1a46e2139f41))
* **studio:** 补齐 ACP CLI、宿主工具与子会话配置 ([#504](https://github.com/ZR233/anywork/issues/504)) ([7e083dd](https://github.com/ZR233/anywork/commit/7e083ddac29a336357be90a77737af5750cf59fb))
* **studio:** 记录 ACP 实时正文输出速度 ([#518](https://github.com/ZR233/anywork/issues/518)) ([82a1f44](https://github.com/ZR233/anywork/commit/82a1f445e67978066f30a22888b5fb670f5474e8))


### Bug Fixes

* **agent-runtime:** 统一 Thread 执行循环与 Resume 控制 ([#515](https://github.com/ZR233/anywork/issues/515)) ([2cfaba3](https://github.com/ZR233/anywork/commit/2cfaba39581b844c0025e8dfff3f86351f8d44ed))
* **agent-runtime:** 统一原生会话资源的安装 ([#520](https://github.com/ZR233/anywork/issues/520)) ([4d9831f](https://github.com/ZR233/anywork/commit/4d9831f2ecca6d139e8b5852a4b483489a76136b))
* **model:** 修复网页搜索选模和结果引用 ([#521](https://github.com/ZR233/anywork/issues/521)) ([ef2f654](https://github.com/ZR233/anywork/commit/ef2f65451ba79883ff98ba0f1e3b8abbb3f018da))
* **model:** 显式禁用 Responses 工具参数严格化 ([#513](https://github.com/ZR233/anywork/issues/513)) ([1d69f8b](https://github.com/ZR233/anywork/commit/1d69f8ba04dcf027d829fe7c44887e00f6343c54))
* **studio:** 保留 ACP 真实输入并隐藏宿主指令回显 ([#493](https://github.com/ZR233/anywork/issues/493)) ([1387615](https://github.com/ZR233/anywork/commit/1387615cf0a45147b3a792456ab898b5d72d6b07))
* **studio:** 修复 Windows 旧会话迁移与冷快照读取 ([#511](https://github.com/ZR233/anywork/issues/511)) ([b654181](https://github.com/ZR233/anywork/commit/b654181b2cc78bcefff6156e2c2aa08a19485c17))
* **studio:** 修复冷会话继续执行的准入顺序 ([#482](https://github.com/ZR233/anywork/issues/482)) ([d66fed1](https://github.com/ZR233/anywork/commit/d66fed157fa56c21eb93d568b27191e4d00baba2))
* **studio:** 修复后台工具结果分页回查 ([#524](https://github.com/ZR233/anywork/issues/524)) ([eedc342](https://github.com/ZR233/anywork/commit/eedc34296e7666c26ca1baf910eb338a2fede0c5))
* **studio:** 修复工作组耗时显示 ([#523](https://github.com/ZR233/anywork/issues/523)) ([ec4995d](https://github.com/ZR233/anywork/commit/ec4995d49862b3fea8d0dd90bbb9fb41c192668e))
* **studio:** 全量列出模型并主动比较近期评价 ([#490](https://github.com/ZR233/anywork/issues/490)) ([a4a0946](https://github.com/ZR233/anywork/commit/a4a094627f9fbfffd11e5ccba8fd00bb418ba476))
* **studio:** 完善 ACP 会话展示与成员目录 ([#466](https://github.com/ZR233/anywork/issues/466)) ([744a6e1](https://github.com/ZR233/anywork/commit/744a6e17d29d417d0d9dcc3ff06234e1de00390c))
* **studio:** 完整展开工作组并统一时间线滚动 ([#506](https://github.com/ZR233/anywork/issues/506)) ([1b34b48](https://github.com/ZR233/anywork/commit/1b34b48a062a1d95270768df8706f501c8d4d7fb))
* **studio:** 将时间线复制图标移至气泡外 ([#522](https://github.com/ZR233/anywork/issues/522)) ([34ec5b6](https://github.com/ZR233/anywork/commit/34ec5b60bacdd72e3c0a892bbf9fb630bf75df4d))
* **studio:** 折叠 ACP 过程分组并补齐阶段进展 ([#502](https://github.com/ZR233/anywork/issues/502)) ([4155535](https://github.com/ZR233/anywork/commit/4155535adcae164f846b88ce7ba0ccde217a3025))
* **studio:** 拆分工具展示策略并补齐国际化 ([#503](https://github.com/ZR233/anywork/issues/503)) ([0581923](https://github.com/ZR233/anywork/commit/0581923527e17ddfccbb3c20de49eb042a0926fb))
* **studio:** 按文本展示网页搜索与抓取结果 ([#500](https://github.com/ZR233/anywork/issues/500)) ([b8098d2](https://github.com/ZR233/anywork/commit/b8098d2192375d8e1e93bd6fe8892704b63aef40))
* **studio:** 统一上级智能体消息气泡展示 ([#474](https://github.com/ZR233/anywork/issues/474)) ([fd4b03d](https://github.com/ZR233/anywork/commit/fd4b03d504a79dd9956435031cd4491fda4d462a))
* **studio:** 统一发送框与动态配置菜单 ([#501](https://github.com/ZR233/anywork/issues/501)) ([6230bb4](https://github.com/ZR233/anywork/commit/6230bb450ccdb29c1c84cb578f9a65fc36071c3d))
* **tools:** 为 Lua 回执语法错误提供局部恢复指引 ([#489](https://github.com/ZR233/anywork/issues/489)) ([8c1c658](https://github.com/ZR233/anywork/commit/8c1c6588f3ba367ed86fb3c423381d3a0d92bf28))
* **tools:** 分离 Lua 编排代码与输入数据 ([#473](https://github.com/ZR233/anywork/issues/473)) ([8fb71a6](https://github.com/ZR233/anywork/commit/8fb71a6ce303a2591f0855e0bc9effe74945098f))


### Performance

* **ci:** 共享 anywk 与 bridge 的原生发布编译缓存 ([#516](https://github.com/ZR233/anywork/issues/516)) ([04725a4](https://github.com/ZR233/anywork/commit/04725a464ad8a9e6e1590eadf6f478d100d8bc13))


### Refactoring

* **bridge:** 收敛订阅生命周期并传递取消回执 ([#465](https://github.com/ZR233/anywork/issues/465)) ([29c1caa](https://github.com/ZR233/anywork/commit/29c1caadb8c9e7bd14b2d195899ec05edc10d695))
* **client:** 统一资源作用域与关闭确认 ([#472](https://github.com/ZR233/anywork/issues/472)) ([219c40f](https://github.com/ZR233/anywork/commit/219c40f644a54c4e535d605d047f2a7efbc2007a)), closes [#443](https://github.com/ZR233/anywork/issues/443)
* **lifecycle:** 完成总计划验收与遗留清理 ([#484](https://github.com/ZR233/anywork/issues/484)) ([d1234b1](https://github.com/ZR233/anywork/commit/d1234b1d399036092b943607bf026e7379e7eaea))
* **model:** 拆分厂商协议与共享运行时 ([#517](https://github.com/ZR233/anywork/issues/517)) ([df4d07d](https://github.com/ZR233/anywork/commit/df4d07d34a709e58d47def879edc7857707d33ac))
* **model:** 精简模型运行时并拆分认证职责 ([#512](https://github.com/ZR233/anywork/issues/512)) ([d6cf8b7](https://github.com/ZR233/anywork/commit/d6cf8b7203ec56c08462db6e9048734fc869c124))
* **protocol:** 清理并按领域归属迁移 pl-protocol 定义 ([#496](https://github.com/ZR233/anywork/issues/496)) ([8b30434](https://github.com/ZR233/anywork/commit/8b3043435007b268b1dd51dbbe053e11d8b5cdf1))
* **runtime:** 统一观察作用域并回收主题注册 ([#476](https://github.com/ZR233/anywork/issues/476)) ([c8548e0](https://github.com/ZR233/anywork/commit/c8548e0a6ce027770ad4858ecb6c14f9f2e32098))
* **studio:** 清理实时存储回查并补齐解耦验收 ([#509](https://github.com/ZR233/anywork/issues/509)) ([ce7db34](https://github.com/ZR233/anywork/commit/ce7db345ebe0ff3d0cf55ece3e54b5a52099259b))
* **studio:** 独立 Current 与 History 并迁移 Timeline ([#488](https://github.com/ZR233/anywork/issues/488)) ([b126ebd](https://github.com/ZR233/anywork/commit/b126ebd72a7d00ff3a4844ead9b6931cc4aef337))
* **studio:** 精简集成测试职责并清理手写焦点控制与测试文档 ([#494](https://github.com/ZR233/anywork/issues/494)) ([ce69f2d](https://github.com/ZR233/anywork/commit/ce69f2d97e2e40717b3764cea30f675848577662))
* **studio:** 统一宿主工具注册与 Host MCP 自动投影 ([#505](https://github.com/ZR233/anywork/issues/505)) ([889adaf](https://github.com/ZR233/anywork/commit/889adaf8bd4e0423777a597aa1f6d6e059b52fda))

## [6.43.0](https://github.com/ZR233/anywork/compare/v6.42.0...v6.43.0) (2026-11-15)


### ⚠ BREAKING CHANGES

* **studio:** 主时间线 HTTP 接口改为 presentation v6 与 reader v1 的显式握手和 next 拉取；删除主时间线 events 路由。FRB、SDK 与界面迁移在关联开发 PR 中继续完成。
* **studio:** 主时间线 HTTP 接口改为 presentation v6 与 reader v1 的显式握手和 next 拉取；删除主时间线 events 路由。FRB、SDK 与界面迁移在关联开发 PR 中继续完成。

### Features

* **runtime:** 导出完整运行轨迹、用量与关闭结果 ([#445](https://github.com/ZR233/anywork/issues/445)) ([4e3937e](https://github.com/ZR233/anywork/commit/4e3937ec8c1fa0b2b1cd14085d11c87c6a2021f2))
* **studio:** 后台准备并复用反重力 ACP 服务 ([#447](https://github.com/ZR233/anywork/issues/447)) ([a8b4be7](https://github.com/ZR233/anywork/commit/a8b4be7a59b6cf294469cd4a1221acf5ce0edf4b))
* **studio:** 重构 ACP 会话创建与输入体验 ([#461](https://github.com/ZR233/anywork/issues/461)) ([0e462e0](https://github.com/ZR233/anywork/commit/0e462e0626f6f698ac9e4ac6fdf27ecd9b50136a))


### Bug Fixes

* **lsp:** 修复 Windows 宿主发现远程语言服务配置 ([#460](https://github.com/ZR233/anywork/issues/460)) ([4d822ea](https://github.com/ZR233/anywork/commit/4d822ea19cc054d4cdf5f53184a10e2c0f317036))
* **studio:** 修复历史分页、后台回执与 SQLite 采样 ([#455](https://github.com/ZR233/anywork/issues/455)) ([ec2234b](https://github.com/ZR233/anywork/commit/ec2234b89e219f28940cd4c76d32293befaa2267))
* **studio:** 修复旧会话迁移依赖字段顺序导致恢复失败 ([#458](https://github.com/ZR233/anywork/issues/458)) ([96d3c15](https://github.com/ZR233/anywork/commit/96d3c1537f3af384649efc9179b2f6b19f2f51b9))
* **studio:** 避免未编辑账号切换供应商时误弹确认 ([#452](https://github.com/ZR233/anywork/issues/452)) ([64fe0b6](https://github.com/ZR233/anywork/commit/64fe0b6ad6887721f20c969c9e55bd78459a8f7e))


### Refactoring

* **studio:** 将主时间线改为游标拉取 ([#446](https://github.com/ZR233/anywork/issues/446)) ([0918001](https://github.com/ZR233/anywork/commit/09180017cee2683dc3e72abbba9ec128285806b0))
* **studio:** 收敛历史持久化并迁移业务消费者 ([#450](https://github.com/ZR233/anywork/issues/450)) ([fd37c65](https://github.com/ZR233/anywork/commit/fd37c6512de0fc3bedd91a427c59a0214ef22d2b))
* **studio:** 重构工作组与工具详情展示 ([#462](https://github.com/ZR233/anywork/issues/462)) ([6c08d6f](https://github.com/ZR233/anywork/commit/6c08d6f41946d01159f1dbb6dc73d7b6921a7ea4))

## [6.42.0](https://github.com/ZR233/anywork/compare/v6.41.0...v6.42.0) (2026-11-14)


### Bug Fixes

* **studio:** 修复第22版会话库升级时被错误拒绝 ([#448](https://github.com/ZR233/anywork/issues/448)) ([4d7d0ca](https://github.com/ZR233/anywork/commit/4d7d0caee6d1edb2a056e2a7ec67b404d5c9dd09))

## [6.41.0](https://github.com/ZR233/anywork/compare/v6.40.0...v6.41.0) (2026-11-14)


### ⚠ BREAKING CHANGES

* **studio:** 展示协议升级到 presentation v6，展示历史使用单一 BlockOrder，旧展示游标须重新打开。

### Features

* **studio:** ACP 通过 MCP 复用普通会话远程能力 ([#434](https://github.com/ZR233/anywork/issues/434)) ([b2c9b92](https://github.com/ZR233/anywork/commit/b2c9b9243cd9dc98fb2843a9085a9bfb740b52bf))


### Bug Fixes

* **lsp:** 修复保存后语言服务诊断不刷新 ([#436](https://github.com/ZR233/anywork/issues/436)) ([5a26fd1](https://github.com/ZR233/anywork/commit/5a26fd1ab1e326f627d7de44467dcb9ab52619ab))
* **lsp:** 修复配置自动加载并完善首次使用指引 ([#438](https://github.com/ZR233/anywork/issues/438)) ([9ce1277](https://github.com/ZR233/anywork/commit/9ce127769bb6b6c669532a562584069cbb55780a))


### Refactoring

* **studio:** 统一 ConversationStore 与完成原件内存准入 ([#435](https://github.com/ZR233/anywork/issues/435)) ([cb52476](https://github.com/ZR233/anywork/commit/cb52476b50eadf6dffc08c282a3f43f6ca582b7e))
* **studio:** 统一展示块顺序与有界分页 ([#437](https://github.com/ZR233/anywork/issues/437)) ([f32e62c](https://github.com/ZR233/anywork/commit/f32e62c80f3572c552f092854dad427af579d60d))

## [6.40.0](https://github.com/ZR233/anywork/compare/v6.39.0...v6.40.0) (2026-11-13)


### Features

* **studio:** 使用 clap 实现 anywk 生产命令行宿主 ([#427](https://github.com/ZR233/anywork/issues/427)) ([979bdf1](https://github.com/ZR233/anywork/commit/979bdf12698836423d02863368bb164076b8b799))


### Bug Fixes

* **studio:** 修复 Windows 创建 SSH 工作树失败 ([79d1472](https://github.com/ZR233/anywork/commit/79d1472a7f4731ae34b75fa20720cd79de99d318))
* **studio:** 修复机器人工作区恢复时的路径比较 ([36776ba](https://github.com/ZR233/anywork/commit/36776badbf93a3f000a0c894c345fea4b9760b54))
* **studio:** 统一 Windows 与 Linux 更新能力 ([#415](https://github.com/ZR233/anywork/issues/415)) ([40bd761](https://github.com/ZR233/anywork/commit/40bd761b442e6f39aa4c599c0c122262b08c50d2))

## [6.39.0](https://github.com/ZR233/anywork/compare/v6.38.0...v6.39.0) (2026-11-13)


### ⚠ BREAKING CHANGES

* **agent-runtime:** exec 接受 Lua code；原 shell 工具改名为 exec_command，并通过冻结的 tools 目录调用。嵌套工具回执可靠保存，模型只接收选定输出。
* **studio:** presentation 协议升级为 v5，WorkTiming.startedAt 改为可空，Rust、FRB 与 Dart Client 必须同步升级。
* **studio:** 更新快照改为 activity 与 readyUpdate，准备操作仅返回完成结果；取消当前轮次与停止后台调度拆为独立接口，调用方须同步升级。
* **studio:** presentation v4 和 history22 仅支持当前工作组快照，旧快照明确拒绝且保留原文件，不迁移或清空。
* **studio:** 更新 API 改从 pl-studio-update 导入，统计 API 改从 pl-studio-statistics 导入；删除 pl-studio-runtime 中的旧模块和重导出。
* **studio:** 统一会话工作尾组与可见内容边界 ([#368](https://github.com/ZR233/anywork/issues/368))
* **model:** ModelInvocationContext 和 ModelTurnOptions 的原始缓存键 setter 改为 with_prompt_cache_scope；ModelCompactionRequest 不再携带重复的 prompt_cache_key。

### Features

* **agent-runtime:** 使用 Lua 编排 Native 工具并隔离中间结果 ([#377](https://github.com/ZR233/anywork/issues/377)) ([fb85eab](https://github.com/ZR233/anywork/commit/fb85eabacd3b081ddd242481db805c1208cf3ce8))
* **studio:** 侧栏设置旁显示更新 ([#407](https://github.com/ZR233/anywork/issues/407)) ([7fe2236](https://github.com/ZR233/anywork/commit/7fe22362ca355fff51f238616af0b2fcb15428d6))
* **studio:** 实现 ACP Host MCP 与双向智能体协作 ([#376](https://github.com/ZR233/anywork/issues/376)) ([3965b77](https://github.com/ZR233/anywork/commit/3965b7732e7c74c94df2b9deb2bb9175b1e99eb1))


### Bug Fixes

* **model:** 统一缓存策略与智能体隔离 ([#373](https://github.com/ZR233/anywork/issues/373)) ([46dd64c](https://github.com/ZR233/anywork/commit/46dd64ceb9bd6fc81eaaf7996c07f6ed76538891))
* **studio:** 优化输入控制并升级 Flutter 3.50 ([#372](https://github.com/ZR233/anywork/issues/372)) ([88d83ff](https://github.com/ZR233/anywork/commit/88d83ffdaf789aa461a4df91302d29855e75dd43))
* **studio:** 修复 deb 安装后的桌面图标 ([#374](https://github.com/ZR233/anywork/issues/374)) ([33fcaba](https://github.com/ZR233/anywork/commit/33fcaba5708cb51fcba3baf3bf4bfc24a980de7c))
* **studio:** 修复上下文压缩状态重复展示 ([#379](https://github.com/ZR233/anywork/issues/379)) ([7113ae5](https://github.com/ZR233/anywork/commit/7113ae5df352d594d3f00dad2f7d4d4aac8eb09b))
* **studio:** 修复模型取消与 ACP 回收验证竞态 ([#406](https://github.com/ZR233/anywork/issues/406)) ([030199e](https://github.com/ZR233/anywork/commit/030199e2e3439d76cec048047dc01658c2d54758))
* **studio:** 修复生命周期异步状态过大导致的栈溢出 ([#418](https://github.com/ZR233/anywork/issues/418)) ([b0aa4b0](https://github.com/ZR233/anywork/commit/b0aa4b0b46f62a0d754b7ba022600562c270577f))
* **studio:** 修复组件预览热更新超时并收紧启动包装 ([#384](https://github.com/ZR233/anywork/issues/384)) ([e9fee9c](https://github.com/ZR233/anywork/commit/e9fee9c2d4bba64c3a168e61fcaaa456d9e4e6e5))
* **studio:** 修复计划正文在导航后无法恢复加载 ([#375](https://github.com/ZR233/anywork/issues/375)) ([a7fc6cc](https://github.com/ZR233/anywork/commit/a7fc6cc64928da1db3ae4594a5a2f57e3c541509))
* **studio:** 允许删除工作树注册已丢失的会话 ([#404](https://github.com/ZR233/anywork/issues/404)) ([63a1c13](https://github.com/ZR233/anywork/commit/63a1c131e6e901e1243357d7b0cc704a253acb39))
* **studio:** 允许规划阶段准备项目探索环境 ([#366](https://github.com/ZR233/anywork/issues/366)) ([d6a0db1](https://github.com/ZR233/anywork/commit/d6a0db15b30ea9e5c8aa08c7a5a007ee99ceae1d))
* **studio:** 同步可空工作组时间的 OpenAPI 契约测试 ([#420](https://github.com/ZR233/anywork/issues/420)) ([eb945be](https://github.com/ZR233/anywork/commit/eb945be6217207bbe94fa784fb909b623753df2b))
* **studio:** 完善 MCP 会话隔离与显式恢复 ([#398](https://github.com/ZR233/anywork/issues/398)) ([4a756fe](https://github.com/ZR233/anywork/commit/4a756fe9f38409c66492ab4390c3f9d639a6666c))
* **studio:** 底部状态栏左对齐并直接显示阶段与词元速度 ([#369](https://github.com/ZR233/anywork/issues/369)) ([fef18b3](https://github.com/ZR233/anywork/commit/fef18b3f587acd5eb33484b5ba396ed0c28871a3))
* **studio:** 持续检查更新并统一事件分发 ([#412](https://github.com/ZR233/anywork/issues/412)) ([c336ad5](https://github.com/ZR233/anywork/commit/c336ad54cd924cb6ba37d64355e0b14a22bd9d0b))
* **studio:** 按目录租约隔离并回收 LSP 资源 ([#370](https://github.com/ZR233/anywork/issues/370)) ([1a0142c](https://github.com/ZR233/anywork/commit/1a0142cf731cac78209588475fe6d452adf99045))
* **studio:** 确认 Windows GUI 准备树完成并清理回收职责 ([#383](https://github.com/ZR233/anywork/issues/383)) ([5de7dcc](https://github.com/ZR233/anywork/commit/5de7dcc77887f6b4c8fb8ae89d809d3bf37edbd7))
* **studio:** 等待工具条目改用旋转沙漏 ([#405](https://github.com/ZR233/anywork/issues/405)) ([80dff92](https://github.com/ZR233/anywork/commit/80dff922843a1f4461eb96ce35d658be97e58092))
* **studio:** 精简模型请求并恢复旧会话读取 ([#416](https://github.com/ZR233/anywork/issues/416)) ([477bd49](https://github.com/ZR233/anywork/commit/477bd49a9993c43ee5a202bc4bb1dbc5f419841c))
* **studio:** 统一会话工作尾组与可见内容边界 ([#368](https://github.com/ZR233/anywork/issues/368)) ([4471c46](https://github.com/ZR233/anywork/commit/4471c46ce3a6e9074149c276753b258b2bcccb8a))
* **studio:** 统一工作组生命周期计时并精简快照 ([#410](https://github.com/ZR233/anywork/issues/410)) ([0e66d2a](https://github.com/ZR233/anywork/commit/0e66d2a1bd91661fd5a26fe1f289699da9334ca7))
* **studio:** 缩小输入准入的异步栈占用 ([#409](https://github.com/ZR233/anywork/issues/409)) ([9e44466](https://github.com/ZR233/anywork/commit/9e4446633cc1a6442f2ddc6233b2020ecaba5faa))
* **studio:** 隔离会话删除进度保存失败并明确删除中状态 ([#411](https://github.com/ZR233/anywork/issues/411)) ([1e40a2d](https://github.com/ZR233/anywork/commit/1e40a2d6ca9046dcaa10831a7cba33421c4c54a4))


### Performance

* **ci:** 修复 Rust 缓存并分离大规模测试 ([#402](https://github.com/ZR233/anywork/issues/402)) ([fa1c730](https://github.com/ZR233/anywork/commit/fa1c730c75a39a925b4999b6aa5102747cd66b30))
* **ci:** 共享同次运行的桌面验收编译产物 ([#401](https://github.com/ZR233/anywork/issues/401)) ([641d81f](https://github.com/ZR233/anywork/commit/641d81f3aeeb956291b7a6b354747676f7d0194f))
* **ci:** 减少原生生命周期套件重复构建 ([#396](https://github.com/ZR233/anywork/issues/396)) ([c93795c](https://github.com/ZR233/anywork/commit/c93795c82f69fda0799634e78ac387438148a5fc))
* **ci:** 复用模拟供应商产物并验证 Release 构建 ([#403](https://github.com/ZR233/anywork/issues/403)) ([2945927](https://github.com/ZR233/anywork/commit/2945927e56f867a3e4aceacd744fb44f483cbf0d))


### Refactoring

* **remote:** 统一单 SSH 前台执行器与受管进程接口 ([#399](https://github.com/ZR233/anywork/issues/399)) ([bbe369a](https://github.com/ZR233/anywork/commit/bbe369a4f7c80e528bfcbda595055b9e927637d7))
* **studio:** 拆分 runtime 更新与统计职责 ([#408](https://github.com/ZR233/anywork/issues/408)) ([e4431f7](https://github.com/ZR233/anywork/commit/e4431f787164daae8d6e8636e0cbe01203c70425))
* **studio:** 统一无头实验并清理历史入口 ([#382](https://github.com/ZR233/anywork/issues/382)) ([25e7f63](https://github.com/ZR233/anywork/commit/25e7f63a5c9e9d65de0c0f618e3bcf8684c24e4e))
* **test:** 下移 Flutter 组件测试并修复 ACP 中断交互 ([#395](https://github.com/ZR233/anywork/issues/395)) ([d3c152a](https://github.com/ZR233/anywork/commit/d3c152a7eb4c911a0e9624103707840fd87a89b9))

## [6.38.0](https://github.com/ZR233/anywork/compare/v6.37.0...v6.38.0) (2026-11-11)


### ⚠ BREAKING CHANGES

* **remote:** 远端协议升级为 13，移除资源预算 API、Configure/Capacity 消息与配额诊断字段，客户端与辅助程序必须同步升级。
* **studio:** AccountUsageRepository.observeVisible 已移除，调用方需按账号使用 observeAccount 和 refresh；ACP 认证快照增加必填 activeOperation 字段（无操作时为 null）。
* **studio:** ACP 账户定义迁至用户级 acp/<id>.toml，移除旧内嵌 provider 配置；公共会话目录命令返回 SessionDirectoryRow，Native mode 仅根成员有值，Dart ACP 文档修订使用 BigInt。受支持旧配置通过迁移保留。
* **studio:** MCP 服务默认作为可选依赖后台准备；需要首轮工具就绪的服务须显式设置 required = true。Rust 内置配置构造接口同步接收 required 参数。
* **studio:** ThreadDirectoryFrame.rows 替换为有序 threadIds；条目内容需通过 observeThread(threadId) 取得。HTTP 一次性目录分页继续返回完整行。
* **tools:** GitPolicy 返回独立 GitError；GitCredentialProvider 错误需实现标准 Error + Send + Sync，Git 绑定需能将后端错误保留为标准 source。宿主原始 GitError 通过 GitHostError::original 受信访问，不再沿公开错误链展开。
* **studio:** show_image 已整合到 show_files；旧会话记录保留只读展示。
* **studio:** HTTP /events 仅交付内容，状态改由 /state/events 交付；Rust 与 Dart 消费者需迁移独立状态 feed，不保留旧接口回退。

### Features

* **studio:** 修复实时状态栏防抖布局并升级四态动态图标与状态机组件 ([#347](https://github.com/ZR233/anywork/issues/347)) ([9385bb8](https://github.com/ZR233/anywork/commit/9385bb80eb4e26a8430d1067a6c04023f5c6a577))
* **studio:** 内置 Rust Dart 开发与独立 LSP 导航技能 ([#353](https://github.com/ZR233/anywork/issues/353)) ([c889e22](https://github.com/ZR233/anywork/commit/c889e22e47260e830aeff20260c94fe6b361f234))
* **studio:** 实时状态栏现工作组优先展示单行 Markdown 思考摘要 ([#352](https://github.com/ZR233/anywork/issues/352)) ([beba8c0](https://github.com/ZR233/anywork/commit/beba8c0c124ec8f079a3db2b2af92ff0f7cc1508))
* **studio:** 将猫尾活动图标替换为趴卧摇尾猫 ([#330](https://github.com/ZR233/anywork/issues/330)) ([2a38d59](https://github.com/ZR233/anywork/commit/2a38d59d1e915ccf762ca8eb03903230b9dfc1ae))
* **studio:** 按执行工作区配置并异步初始化 LSP ([#328](https://github.com/ZR233/anywork/issues/328)) ([ba83ba7](https://github.com/ZR233/anywork/commit/ba83ba7f83bca67d2458830da2a4ce2263909431))
* **studio:** 接入 ACP 会话界面与动态配置 ([#350](https://github.com/ZR233/anywork/issues/350)) ([5364e4d](https://github.com/ZR233/anywork/commit/5364e4df49ed5e10b6cd9d3c4e54bd02c3f5b3f4))
* **studio:** 接入通用 ACP 业务会话与本机账户配置 ([#342](https://github.com/ZR233/anywork/issues/342)) ([b679a85](https://github.com/ZR233/anywork/commit/b679a85c36514b24301205d92076defdf25a0aa3))
* **studio:** 支持 MCP 配置与工具动态刷新 ([#344](https://github.com/ZR233/anywork/issues/344)) ([3c8019e](https://github.com/ZR233/anywork/commit/3c8019e1c24c43305ba84cec22c3d996fa744374))
* **studio:** 渲染时间线补丁修改片段 ([#338](https://github.com/ZR233/anywork/issues/338)) ([04624ac](https://github.com/ZR233/anywork/commit/04624aceaf1624ed3cf25e701049b5c3431256b9))
* **studio:** 统一文件展示与跨渠道交付 ([#322](https://github.com/ZR233/anywork/issues/322)) ([a75bec2](https://github.com/ZR233/anywork/commit/a75bec295624f3343309c3353d25ea2604489607))
* **studio:** 美化时间线 LSP 系列工具展开展示 ([#357](https://github.com/ZR233/anywork/issues/357)) ([f4cf1cd](https://github.com/ZR233/anywork/commit/f4cf1cd88402fc2eaa475152df0b8832fa5f6a2c))
* **studio:** 重构已启动项并展示实时 LSP 状态 ([#359](https://github.com/ZR233/anywork/issues/359)) ([fedba20](https://github.com/ZR233/anywork/commit/fedba209e0a6a60e26ab4cc10773f71d94877117))


### Bug Fixes

* **agent-runtime:** 工具错误按调用交回模型并继续会话 ([#349](https://github.com/ZR233/anywork/issues/349)) ([c661fc8](https://github.com/ZR233/anywork/commit/c661fc8e2902679fa25e6890dca06f917db1b149))
* **ci:** 修复原生呈现与退出并整理测试门禁 ([#354](https://github.com/ZR233/anywork/issues/354)) ([0e36fa8](https://github.com/ZR233/anywork/commit/0e36fa82734f0cea9bb9787a992767ab5a77cb0c))
* **model:** 修复 Responses 工具输出格式 ([0330773](https://github.com/ZR233/anywork/commit/033077353ec1bc6f2acfb8ecdc98018e6f19699b))
* **model:** 修复降容切模首轮上下文压缩 ([#346](https://github.com/ZR233/anywork/issues/346)) ([da01605](https://github.com/ZR233/anywork/commit/da016054fac04b9c0ccd018c0f62c03cdab0793f))
* **remote:** 删除自建资源配额并恢复 SSH 资源回收 ([#360](https://github.com/ZR233/anywork/issues/360)) ([b64dcc1](https://github.com/ZR233/anywork/commit/b64dcc15506a4126ba73bd065148227e8d8a73e3))
* **studio:** 优化计划确认并收拢组件状态 ([#355](https://github.com/ZR233/anywork/issues/355)) ([3fe20a6](https://github.com/ZR233/anywork/commit/3fe20a60a93a74a7044190de5725cdf24f65da7f))
* **studio:** 使用默认侧栏悬停与焦点交互 ([#341](https://github.com/ZR233/anywork/issues/341)) ([4a8f46e](https://github.com/ZR233/anywork/commit/4a8f46eef67f62a603928e20b706223661d50238))
* **studio:** 修复模型等待与交接后的重复状态行 ([#361](https://github.com/ZR233/anywork/issues/361)) ([354806c](https://github.com/ZR233/anywork/commit/354806c2d071c1b0c9b72c4e45d187e25cf57279))
* **studio:** 删除私有准备会话时跳过故障补偿写入 ([3c48995](https://github.com/ZR233/anywork/commit/3c489956faf9e9e825dfe8034824d6ed271dcddd))
* **studio:** 删除私有准备会话时跳过故障补偿写入 ([7848f36](https://github.com/ZR233/anywork/commit/7848f360e0733b8344de1d1f7f9b09edb2ead1ed))
* **studio:** 发送消息即时回显并明确接收状态 ([#318](https://github.com/ZR233/anywork/issues/318)) ([b93a294](https://github.com/ZR233/anywork/commit/b93a294c74398fbab450b5417dc1d759c4df28b4))
* **studio:** 在正文边界冻结工作记录并分离实时输出 ([#317](https://github.com/ZR233/anywork/issues/317)) ([50cfd1b](https://github.com/ZR233/anywork/commit/50cfd1b981af31332e12dd87a41cbe4f0bf7b8ca))
* **studio:** 完善永久删除容错与可分析诊断 ([#327](https://github.com/ZR233/anywork/issues/327)) ([39bafc8](https://github.com/ZR233/anywork/commit/39bafc8d053f2402385a111acf61c74b74b01368))
* **studio:** 按会话隔离侧栏数据与事件更新 ([#336](https://github.com/ZR233/anywork/issues/336)) ([b401b5e](https://github.com/ZR233/anywork/commit/b401b5e26298a9cd96d6e8c6227e80f522ff8f14))
* **studio:** 收拢 Composer 并修复默认交互 ([#351](https://github.com/ZR233/anywork/issues/351)) ([7224caa](https://github.com/ZR233/anywork/commit/7224caa40f437235b39744b341e3ae7220de2bc5))
* **studio:** 收拢单行实时状态栏与工具工作组 ([#356](https://github.com/ZR233/anywork/issues/356)) ([7772d23](https://github.com/ZR233/anywork/commit/7772d23f4a282ea489a9a9ee06eb2c6caf26bb1a))
* **studio:** 精简计划确认界面并修复重开后的决定入口 ([#331](https://github.com/ZR233/anywork/issues/331)) ([fd1601e](https://github.com/ZR233/anywork/commit/fd1601ed5997b07cb921ae2960d5112f2d915280))
* **studio:** 统一用户长输入回显与正文展示 ([#323](https://github.com/ZR233/anywork/issues/323)) ([66d32aa](https://github.com/ZR233/anywork/commit/66d32aad7d68f73e1d3c6ce42c3fae4f9fafcb95))
* **studio:** 解耦会话状态与正文事件交付 ([#320](https://github.com/ZR233/anywork/issues/320)) ([1a9ec93](https://github.com/ZR233/anywork/commit/1a9ec93ce706c77ecf91a0238cba5b8d72482ef3))
* **studio:** 避免可选 MCP 阻塞新会话准备 ([#345](https://github.com/ZR233/anywork/issues/345)) ([10c9dce](https://github.com/ZR233/anywork/commit/10c9dce4b7564e471eeb686b0a18c90196c64bd1))
* **studio:** 长文本正文直接展示并复用 Markdown 渲染 ([#321](https://github.com/ZR233/anywork/issues/321)) ([a58de0b](https://github.com/ZR233/anywork/commit/a58de0bf047b53d4b7a401d440138bc2754bb7c5))


### Refactoring

* **protocol:** 收敛类型归属并消除搜索重复定义 ([#340](https://github.com/ZR233/anywork/issues/340)) ([f5cdda6](https://github.com/ZR233/anywork/commit/f5cdda6b92510c557a249ef18e41ad73582d184f))
* **studio:** 复用会话输入卡并重构新会话环境栏 ([#329](https://github.com/ZR233/anywork/issues/329)) ([e74ea33](https://github.com/ZR233/anywork/commit/e74ea3399c87e0255093ec6b187db32649affc5b))
* **studio:** 建立会话级资源所有权与 Native 生命周期边界 ([#325](https://github.com/ZR233/anywork/issues/325)) ([d8ac2af](https://github.com/ZR233/anywork/commit/d8ac2afd6917fff955f187b1110cd203f8430730))
* **studio:** 按账号隔离卡片数据流 ([#343](https://github.com/ZR233/anywork/issues/343)) ([d00b79c](https://github.com/ZR233/anywork/commit/d00b79cbde5d412b8eec160ed070d81eae0237b5))
* **studio:** 解耦协作端口并统一产品成员判定 ([#335](https://github.com/ZR233/anywork/issues/335)) ([e89ac1d](https://github.com/ZR233/anywork/commit/e89ac1dfc60afbd5156ea50d4c022b82ce415e27))
* **tools:** 按家族拆分独立工具并适配主线资源所有权 ([#326](https://github.com/ZR233/anywork/issues/326)) ([5f238e9](https://github.com/ZR233/anywork/commit/5f238e9a0b56a73ef409dc1a300bd87a39b398ae))

## [6.37.0](https://github.com/ZR233/anywork/compare/v6.36.0...v6.37.0) (2026-11-08)


### ⚠ BREAKING CHANGES

* **studio:** Native 历史握手切换为 completedHistoryVersion=1，Thread State schema 为17，删除持久工作组展示协议与 ChatBatch.current。
* **studio:** 远端辅助进程协议升级为 12，客户端与随包辅助进程必须同步更新；Rust 远端删除接口现在返回类型化错误并保留删除执行阶段。
* **tool:** ChatBatch 改为 Atom/Source entries，移除旧 messages 及后端展示分组/范围证明入口；FRB、HTTP、SDK 和消费者同步迁移。 必要的 schema 13→14 迁移保留原 ID、完成顺序、内容引用和用户原件， 未知来源时刻保持未知，失败原子回滚，不清库。
* **studio:** 删除 ResourceBudget、ResourcePermit、ResourceKind、ResourcePhase、ResourceBudgetExceeded 及相关 budget 构造参数；关闭报告类型迁至 lifecycle/close_report.dart，调用方须移除预算注入。
* **studio:** ChatBatch 改为 Atom/Source entries，移除旧 messages 及后端展示分组/范围证明入口；FRB、HTTP、SDK 和消费者同步迁移。 必要的 schema 13→14 迁移保留原 ID、完成顺序、内容引用和用户原件， 未知来源时刻保持未知，失败原子回滚，不清库。
* **studio:** 目录 wire（ThreadDirectoryFrame.threads→rows、 ThreadMetadataFrame.thread→row、StudioAgentDirectoryEntry 身份四元组）与 catalog.toml schema（5→6，正式迁移自动升级）为不兼容变更；Native 历史、 检查点与物理目录不迁移不重写。
* **studio:** 当前 Runtime、HTTP、FRB 和 Client 的 zhipuCodingPlan 用量载荷与对应类型统一为 subscription；调用方需更新生成绑定。历史存档仍在原迁移边界解码。
* **studio:** 删除 ACP start.authenticate；调用方先 start.check，再绑定 Required.operationId、连接修订和服务端方法调用 acpAuth.continue。HTTP、FRB 与 Client 同步迁移。
* **agent-runtime:** Rust ModelStepOutput 新增 turn_action 字段；构造方需设置 ModelTurnAction::Finish 或 Continue。已有持久化输出缺省保留原先隐式 finish 语义。
* **studio:** 使用 ChatBatch/CurrentProjection 及按需读取端口替代旧 Timeline 内容 API，旧结构仅在正式迁移边界解码。
* **studio:** 历史页和详情改为独立 reader；唯一呈现消费者显式接纳完成批次，删除旧 patch、revision、历史归约与活动详情查询。
* **studio:** 会话所属归属字段改为 workspaceId/workspace_id，ProjectRecord 改为 WorkspaceRecord。旧字段仅由明确的 v2 迁移边界读取。

### Features

* **assets:** 更新设计资源，新增与删除多个图像文件 ([7e51716](https://github.com/ZR233/anywork/commit/7e51716b72b4ca8da118c2b27064515a52ce7bca))
* **release:** 增加项目级 Linux 构建环境与 DEB 发布 ([#241](https://github.com/ZR233/anywork/issues/241)) ([e57c755](https://github.com/ZR233/anywork/commit/e57c755202c853fa90c9f4e3927058dda41fe5d4))
* **studio:** add macOS desktop support and release CI ([#253](https://github.com/ZR233/anywork/issues/253)) ([ab0cb80](https://github.com/ZR233/anywork/commit/ab0cb808b8152bdba94f430e291039ad50e6e32f))
* **studio:** 区分思考与输出的动态状态图标 ([#312](https://github.com/ZR233/anywork/issues/312)) ([6773bb5](https://github.com/ZR233/anywork/commit/6773bb57f0a6a2b4fb9d41a2d0e7c8954293ce3b))
* **studio:** 增加会话永久删除并在归档时清理工作树 ([#291](https://github.com/ZR233/anywork/issues/291)) ([c7e260e](https://github.com/ZR233/anywork/commit/c7e260e62284390c236475f90e6b786eb12f5561))
* **studio:** 展示 Antigravity 账户剩余额度 ([#248](https://github.com/ZR233/anywork/issues/248)) ([0615329](https://github.com/ZR233/anywork/commit/0615329a5e2e00e9e10922bdb3e3479ea5a9de05))
* **studio:** 接入 Codex 登录和订阅额度 ([#270](https://github.com/ZR233/anywork/issues/270)) ([bfbacd6](https://github.com/ZR233/anywork/commit/bfbacd67ffbaf3d08ed35ea731b1b2f1190f29b3))
* **studio:** 支持 OpenAI ChatGPT 订阅登录 ([#239](https://github.com/ZR233/anywork/issues/239)) ([ca00f2e](https://github.com/ZR233/anywork/commit/ca00f2e5be7f023af81d109b6bfb684ca49b82ae))
* **studio:** 重构反重力账号创建与详情界面并优化登录准备流程 ([#274](https://github.com/ZR233/anywork/issues/274)) ([b97db65](https://github.com/ZR233/anywork/commit/b97db65192427dab443ff69fa6c2ef719541af38))


### Bug Fixes

* **agent-runtime:** 修复规划进展响应导致轮次提前结束 ([#258](https://github.com/ZR233/anywork/issues/258)) ([e711d4a](https://github.com/ZR233/anywork/commit/e711d4a2a3fb0c89940f82bd5d6f8fa41d82dea9))
* **model:** 修复流内错误状态解析与上游失败恢复 ([#250](https://github.com/ZR233/anywork/issues/250)) ([5e83ef5](https://github.com/ZR233/anywork/commit/5e83ef587c55cc83eedffd5edb2779ae98f5fdd0))
* **studio:** 修复 Antigravity 持续连接登录流程 ([#267](https://github.com/ZR233/anywork/issues/267)) ([0ccf2cf](https://github.com/ZR233/anywork/commit/0ccf2cf0e6c78b8392618ea30b4e1eb104135376))
* **studio:** 修复 Windows 反重力 ACP 冷启动阻断登录 ([#256](https://github.com/ZR233/anywork/issues/256)) ([6a44c81](https://github.com/ZR233/anywork/commit/6a44c81e7e9153b13dd786b630517f25ecf11feb))
* **studio:** 修复 Windows 飞书会话路径迁移失败 ([#259](https://github.com/ZR233/anywork/issues/259)) ([044ded3](https://github.com/ZR233/anywork/commit/044ded39cb508b1ad1db8377a24c50e7642e6549))
* **studio:** 修复会话永久删除失败并减少重复校验 ([#309](https://github.com/ZR233/anywork/issues/309)) ([65cbc5b](https://github.com/ZR233/anywork/commit/65cbc5bf52ad4b673dea0feca935855281bc574d))
* **studio:** 修复历史恢复与桌面集成 CI 失败 ([#313](https://github.com/ZR233/anywork/issues/313)) ([2a723a8](https://github.com/ZR233/anywork/commit/2a723a88e11288637e59d06c8e14d40fb4e380e5))
* **studio:** 修复工作组摘要标题与后台工具分组 ([#302](https://github.com/ZR233/anywork/issues/302)) ([d0d23c6](https://github.com/ZR233/anywork/commit/d0d23c697d1e87f1455ee4a17826b60aff1049cc))
* **studio:** 修复已迁移会话无法打开 ([#297](https://github.com/ZR233/anywork/issues/297)) ([dd00ac7](https://github.com/ZR233/anywork/commit/dd00ac796b44d5ced457fbe6f54ecc24097a4daa))
* **studio:** 修复布局迁移后机器人工作区恢复失败 ([#255](https://github.com/ZR233/anywork/issues/255)) ([1caa1a9](https://github.com/ZR233/anywork/commit/1caa1a9f1222330bad6d896424499dca3435cc1f))
* **studio:** 修复持续集成与时间线资源生命周期 ([#296](https://github.com/ZR233/anywork/issues/296)) ([c708d78](https://github.com/ZR233/anywork/commit/c708d785b97bb575eebefa54e314d0064cbe6191))
* **studio:** 修复旧会话树无法归档 ([#271](https://github.com/ZR233/anywork/issues/271)) ([1a47cc7](https://github.com/ZR233/anywork/commit/1a47cc76c58fce94df56234aca24c5db4e9b5573))
* **studio:** 修复旧会话检查点升级顺序 ([#257](https://github.com/ZR233/anywork/issues/257)) ([5c6db1e](https://github.com/ZR233/anywork/commit/5c6db1eb96509ccc3256c689a84c5e2338198cc4))
* **studio:** 修复时间线可靠增量与消费接纳 ([#300](https://github.com/ZR233/anywork/issues/300)) ([8a4821d](https://github.com/ZR233/anywork/commit/8a4821d95203170e40601039307726c2ef5f9419))
* **studio:** 修复重启后远程会话无法删除 ([cc93d1d](https://github.com/ZR233/anywork/commit/cc93d1d9ab131f521a54249a349fd9c68bfeabcd))
* **studio:** 区分正常工作目录保留与恢复故障 ([#254](https://github.com/ZR233/anywork/issues/254)) ([e8263af](https://github.com/ZR233/anywork/commit/e8263af308fc0b79488ea1c9f62dcf0a22516064))
* **studio:** 对齐侧栏项目与会话前导状态图标及文字层级 ([#277](https://github.com/ZR233/anywork/issues/277)) ([f1ed3d1](https://github.com/ZR233/anywork/commit/f1ed3d1311203e040376a67157a2295efb8ddc18))
* **studio:** 对齐子代理列表并稳定状态布局 ([#306](https://github.com/ZR233/anywork/issues/306)) ([9472759](https://github.com/ZR233/anywork/commit/94727597051ea46d3b6808e4958ece6fb15dbeb6))
* **studio:** 对齐实时状态栏设计并统一组件实现 ([#298](https://github.com/ZR233/anywork/issues/298)) ([b8c436e](https://github.com/ZR233/anywork/commit/b8c436e7b77bb0ee17b9aae04a9bc2fd379a3c61))
* **studio:** 对齐工作组与实时状态栏呈现 ([#269](https://github.com/ZR233/anywork/issues/269)) ([7eb22c3](https://github.com/ZR233/anywork/commit/7eb22c3125937a03add65cfac4481fce3d89cbcc))
* **studio:** 恢复会话首帧中的待决计划交互 ([#260](https://github.com/ZR233/anywork/issues/260)) ([2ed07b0](https://github.com/ZR233/anywork/commit/2ed07b06df0823ed1e1d1ea6dedcb0c91d8a8c93))
* **studio:** 按完成边界保存时间线并修复观察热路径 ([#308](https://github.com/ZR233/anywork/issues/308)) ([5992d2a](https://github.com/ZR233/anywork/commit/5992d2af4a58b0abc363c302f520efea79d5069f))
* **studio:** 按概念稿优化侧栏并收敛目录观察 ([#273](https://github.com/ZR233/anywork/issues/273)) ([deced66](https://github.com/ZR233/anywork/commit/deced6695ab2301c8c94474c797bbe4f0de0a9da))
* **studio:** 支持思考概要 Markdown 并合并后台结果组 ([#307](https://github.com/ZR233/anywork/issues/307)) ([e17b2d6](https://github.com/ZR233/anywork/commit/e17b2d646807aac09d55bd53a6d13b4cdfacc3e1))
* **studio:** 移除固定数量资源预算并默认折叠实时状态栏 ([#303](https://github.com/ZR233/anywork/issues/303)) ([8b1eb3c](https://github.com/ZR233/anywork/commit/8b1eb3c6da86777826c2bab98f196a6f1deb53a9))
* **studio:** 精简上下文详情诊断展示 ([#245](https://github.com/ZR233/anywork/issues/245)) ([56dd582](https://github.com/ZR233/anywork/commit/56dd582d5d54d41cb9a3eb17500e783bf51171ea))
* **studio:** 精简会话永久删除并移除菜单图标 ([#305](https://github.com/ZR233/anywork/issues/305)) ([20e49a9](https://github.com/ZR233/anywork/commit/20e49a9189f25a5cef346d90a7fac3edb1eb906d))
* **studio:** 统一时间线展示项与迁移持久化 ([#275](https://github.com/ZR233/anywork/issues/275)) ([5563b58](https://github.com/ZR233/anywork/commit/5563b58d8f91d3ed572b4087540f548c34a87f67))
* **studio:** 统一时间线间距并简化成员布局 ([#304](https://github.com/ZR233/anywork/issues/304)) ([cb79183](https://github.com/ZR233/anywork/commit/cb791836d1af356c197369b8d43b0939c3472f1f))
* **studio:** 调整讨论阶段的规约核实与概念解释提示 ([#310](https://github.com/ZR233/anywork/issues/310)) ([058579b](https://github.com/ZR233/anywork/commit/058579b5f92212651b4f569768fa45bdd833a4ad))
* **studio:** 重构时间线与实时状态呈现 ([#268](https://github.com/ZR233/anywork/issues/268)) ([834c899](https://github.com/ZR233/anywork/commit/834c89921cb2e06bdbcb9769ecfd767467e6e8f2))
* **studio:** 重构计划展示与自适应阅读布局 ([#299](https://github.com/ZR233/anywork/issues/299)) ([89c7613](https://github.com/ZR233/anywork/commit/89c761303838c27ba0f39d4391b9a0c4e160cd34))
* **studio:** 隐藏待用户交互时的冗余实时内容 ([#301](https://github.com/ZR233/anywork/issues/301)) ([b2f3ef7](https://github.com/ZR233/anywork/commit/b2f3ef7d1248beb777dc25494a9a92e2b5df8b95))


### Refactoring

* **mcp:** Thread 独占生命周期、helper 远程转发与按环境独立配置 ([#290](https://github.com/ZR233/anywork/issues/290)) ([7dfe9f6](https://github.com/ZR233/anywork/commit/7dfe9f62561fd461ec733ddebeef564a4876062b)), closes [#286](https://github.com/ZR233/anywork/issues/286)
* **studio:** 优化会话设计稿实时状态栏与工作组整组交接工况 ([#246](https://github.com/ZR233/anywork/issues/246)) ([ded3dcb](https://github.com/ZR233/anywork/commit/ded3dcb99f9f036233c56eeb853c8c7a847e0768))
* **studio:** 优化验证任务调度提示与协作技能 ([#251](https://github.com/ZR233/anywork/issues/251)) ([172e522](https://github.com/ZR233/anywork/commit/172e522730def5caf86dbb35f50f49736d71aed3))
* **studio:** 实现原子完成 Timeline 与事件驱动会话 ([#222](https://github.com/ZR233/anywork/issues/222)) ([c8e6351](https://github.com/ZR233/anywork/commit/c8e6351ce0ea336fd66be2c3a93f77dff20cbb7e))
* **studio:** 拆分会话与智能体身份及后端绑定 (S1) ([#289](https://github.com/ZR233/anywork/issues/289)) ([b8c7b9c](https://github.com/ZR233/anywork/commit/b8c7b9ca07412ba1703fd58b6e01fea5a5fdc760))
* **studio:** 按完成顺序交付不可变历史与业务读取引用 ([#314](https://github.com/ZR233/anywork/issues/314)) ([2d1c7f6](https://github.com/ZR233/anywork/commit/2d1c7f639fe5f132c91a8c437d48630694f62492))
* **studio:** 按需加载会话并统一有序聊天交付 ([#244](https://github.com/ZR233/anywork/issues/244)) ([101b267](https://github.com/ZR233/anywork/commit/101b267d1f187eb1d70948e4e664db9db6ae649b))
* **studio:** 统一会话存储布局与归档生命周期 ([#236](https://github.com/ZR233/anywork/issues/236)) ([c5c4ebb](https://github.com/ZR233/anywork/commit/c5c4ebbebaffef054ea388e34c33ebae19a84cfc))
* **test:** 重构测试与 CI 分层 ([#263](https://github.com/ZR233/anywork/issues/263)) ([a1c78ed](https://github.com/ZR233/anywork/commit/a1c78ed03d938c3f2450b178b446b3c67cfefd74))
* **tool:** 统一本地与 MCP 工具消费契约 ([#295](https://github.com/ZR233/anywork/issues/295)) ([9912e69](https://github.com/ZR233/anywork/commit/9912e69da692c4eb2b0ceca30cbd185315a1eed0))

## [6.36.0](https://github.com/ZR233/anywork/compare/v6.35.0...v6.36.0) (2026-10-30)


### ⚠ BREAKING CHANGES

* **studio:** 移除逐 Thread callsAdmittedSequence/callsDurableSequence；全局内部处理票据明确为 processed_ticket，不再冒充成功耐久。

### Bug Fixes

* **studio:** 修复冷恢复异步链路栈溢出 ([#238](https://github.com/ZR233/anywork/issues/238)) ([3bbdbcf](https://github.com/ZR233/anywork/commit/3bbdbcf7ff210e62cf798aa936f627a75c446208))
* **studio:** 精简统计调用历史行 ([#237](https://github.com/ZR233/anywork/issues/237)) ([22c3151](https://github.com/ZR233/anywork/commit/22c31517b81bb9a1c311659f79d2776be41ec41e))
* **studio:** 统一工作树绑定生命周期与恢复诊断 ([#233](https://github.com/ZR233/anywork/issues/233)) ([e5bbbd2](https://github.com/ZR233/anywork/commit/e5bbbd2b1cac6e1a7227cc362e5b09811bb4b629)), closes [#231](https://github.com/ZR233/anywork/issues/231)
* **studio:** 统一计量并简化调用诊断保存 ([#232](https://github.com/ZR233/anywork/issues/232)) ([53de19f](https://github.com/ZR233/anywork/commit/53de19f672ef29e74c83b6083ab3478f3063021d))

## [6.35.0](https://github.com/ZR233/anywork/compare/v6.34.0...v6.35.0) (2026-10-30)


### Features

* **studio:** 支持手动选择界面语言 ([#229](https://github.com/ZR233/anywork/issues/229)) ([385db8b](https://github.com/ZR233/anywork/commit/385db8b94612fca9f0cfab769ba33f34e67cf8d0))
* **studio:** 支持非项目新会话与文档目录工作区 ([#226](https://github.com/ZR233/anywork/issues/226)) ([fba61fb](https://github.com/ZR233/anywork/commit/fba61fb69e065e077c4563f4b72bc0f534953a70))


### Bug Fixes

* **studio:** 统一时间线 Markdown 展示与自动换行 ([#223](https://github.com/ZR233/anywork/issues/223)) ([395a9d6](https://github.com/ZR233/anywork/commit/395a9d60b9ab3b943493429aee8276c823eb585a))


### Refactoring

* **studio:** 统一 TOML 文件级版本迁移 ([#225](https://github.com/ZR233/anywork/issues/225)) ([bff9f78](https://github.com/ZR233/anywork/commit/bff9f78f7c32d31e19311781b8d89bf0a7bcfd9d))

## [6.34.0](https://github.com/ZR233/anywork/compare/v6.33.0...v6.34.0) (2026-10-29)


### ⚠ BREAKING CHANGES

* **studio:** 账号目录传输采用 schema19 模板描述符，补齐能力后的 enriched revision 为不透明身份值。 共享 Client mutation 在成功准入后的失败改为返回本次冻结 OperationState，准入前错误仍抛出。
* **studio:** 移除 docx、pdf、powerpoint、xlsx 旧内置技能及 cargo xtask sync-skills，不保留别名；使用独立 office-* 能力，PDF 工作流限定为 Office 导出。
* **studio:** 移除旧会话逐帧拉取与前端混合读取接口，改用有界类型化订阅、独立读取 DTO 和领域 Repository。GUI 仅为实际可见会话声明正文需求，其他消费者与可靠保存独立继续。
* **studio:** release-gui stage 必须提供 --bundle <路径>，只消费预构建运行包，不再隐式编译 Flutter/Rust。

### ci

* **studio:** 优化缓存并拆分 Windows 发布检查点 ([#211](https://github.com/ZR233/anywork/issues/211)) ([bbffacc](https://github.com/ZR233/anywork/commit/bbffaccc485b4042631f606d145e0ed01402a6ad))


### Features

* **studio:** 完善 Task 职责与可靠审查回送 ([#210](https://github.com/ZR233/anywork/issues/210)) ([1c003d9](https://github.com/ZR233/anywork/commit/1c003d918229520e62fbd12edae0521c8dee3d56))
* **studio:** 重构账号设置与统一 typed 导航 ([#213](https://github.com/ZR233/anywork/issues/213)) ([36bf9e3](https://github.com/ZR233/anywork/commit/36bf9e367f27d369e57e238c9c0f7fd995d04fd2))


### Bug Fixes

* **studio:** 修复 Windows 工作树会话初始化失败 ([#214](https://github.com/ZR233/anywork/issues/214)) ([4bcebff](https://github.com/ZR233/anywork/commit/4bcebff200196f547c3681ad20c8073093583fa3))


### Refactoring

* **studio:** 精简任务协作提示并明确工具参数语义 ([#219](https://github.com/ZR233/anywork/issues/219)) ([422f828](https://github.com/ZR233/anywork/commit/422f828bb536252ffea715356a752d3ffb1a8a64))
* **studio:** 统一内置 Office 技能与动态发现 ([#215](https://github.com/ZR233/anywork/issues/215)) ([89482d7](https://github.com/ZR233/anywork/commit/89482d710d1c571dd8125209b688794db020c75e))
* **studio:** 重构会话界面与订阅式消息流 ([#187](https://github.com/ZR233/anywork/issues/187)) ([d461dd9](https://github.com/ZR233/anywork/commit/d461dd9d14bfedfb3f5bafb2a66406a7ba75ae1d))

## [6.33.0](https://github.com/ZR233/anywork/compare/v6.32.0...v6.33.0) (2026-10-28)


### ⚠ BREAKING CHANGES

* **tool:** exec 新结果使用 pl.tool.exec v2，远程协议升级为 10；host/helper 必须同步升级，命令捕获与归档接口改为原始双流和每流确认偏移。
* **tool:** 移除 list_files 工具和 WorkspaceFileBackend 的 list/close_listing 接口；模型应通过 exec 使用 rg 等命令搜索，read_file 路径错误不再附加候选搜索结果。
* **tool:** 模型可见工具目录不再提供 read_file，读取文件内容需通过 exec 调用 平台读取命令。
* **agent-runtime:** ModelToolCall 新增 rejection 字段，外部正常调用构造需填 None；ModelOutputViolation 新增 ToolCallRejected 和 ToolPermissionRevoked，穷尽匹配需处理。旧持久化记录保持可读，不推断新增拒绝事实。
* **studio:** 重构任务模式全屏流程页与详情交互 ([#198](https://github.com/ZR233/anywork/issues/198))

### Features

* **studio:** 完善思考与工具工作组独立组件与预览 ([#199](https://github.com/ZR233/anywork/issues/199)) ([1fd210e](https://github.com/ZR233/anywork/commit/1fd210e006e3e1c71cc2fa10aef6a274d40ae7c9))
* **studio:** 重构会话实时状态栏组件，支持泛型工具消息与无框纯文本流展示 ([#208](https://github.com/ZR233/anywork/issues/208)) ([932a17f](https://github.com/ZR233/anywork/commit/932a17f51e1ce8f2dc500a31dd8e19bb9fae39b3)), closes [#207](https://github.com/ZR233/anywork/issues/207)


### Bug Fixes

* **agent-runtime:** 接通 apply_patch freeform 声明并修复缩进被吞 ([#206](https://github.com/ZR233/anywork/issues/206)) ([6c6cc66](https://github.com/ZR233/anywork/commit/6c6cc661d36e2baa82dc9e75429c4be4d9f2bdef))
* **agent-runtime:** 让未知工具调用进入有限纠错流程 ([#201](https://github.com/ZR233/anywork/issues/201)) ([8fc85f7](https://github.com/ZR233/anywork/commit/8fc85f72c7435398acd1b59a8b685188776dec47))
* **model:** 统一模型名称的人工、在线与内置优先级 ([#197](https://github.com/ZR233/anywork/issues/197)) ([e7e537a](https://github.com/ZR233/anywork/commit/e7e537a0b72c094613fcab986ee5f2b46ef7f267))
* **tool:** 重构 exec 执行与失败恢复契约 ([#204](https://github.com/ZR233/anywork/issues/204)) ([ad6e705](https://github.com/ZR233/anywork/commit/ad6e705c5267de2c68e7171326f6ea37d4596b77))


### Refactoring

* **studio:** 重构任务模式全屏流程页与详情交互 ([#198](https://github.com/ZR233/anywork/issues/198)) ([5635173](https://github.com/ZR233/anywork/commit/5635173eba2cba4990e9655cbcecee8d6c159f43))
* **tool:** 移除 list_files 并改用显式命令搜索 ([#202](https://github.com/ZR233/anywork/issues/202)) ([0976d78](https://github.com/ZR233/anywork/commit/0976d7828b4be783519542925e377a54cb2f324e))
* **tool:** 移除 read_file 工具，文件读取统一走 exec ([#205](https://github.com/ZR233/anywork/issues/205)) ([019221e](https://github.com/ZR233/anywork/commit/019221e89760022a21cb4be4b084a47ac577233e))

## [6.32.0](https://github.com/ZR233/anywork/compare/v6.31.0...v6.32.0) (2026-10-27)


### ⚠ BREAKING CHANGES

* **studio:** close_agent 移除 workspaceDisposition，使用 target/force 参数及逐成员 executionClosed/worktreeCleanup 结果；worktree 派生要求实际 caller 干净且有有效 HEAD，最终关闭后不可续跑或新增评价。

### Bug Fixes

* **studio:** 修复 Windows Antigravity 服务器准备与登录 ([#194](https://github.com/ZR233/anywork/issues/194)) ([8911ce7](https://github.com/ZR233/anywork/commit/8911ce7444e5c9dd96e0c74617c30a68473da303))
* **studio:** 修复工作树派生、最终关闭与恢复隔离 ([#196](https://github.com/ZR233/anywork/issues/196)) ([bf35812](https://github.com/ZR233/anywork/commit/bf35812a85cd32f59db18dad0e63ddc16242aa13))

## [6.31.0](https://github.com/ZR233/anywork/compare/v6.30.0...v6.31.0) (2026-10-27)


### ⚠ BREAKING CHANGES

* **storage:** 移除旧 journal 读取和重放 API，migrate_to_current 不再接收 transform 回调。模型普通回执解码仅接受当前格式，嵌入式宿主须显式执行 runtime::migration 生产者转换；pre-v2 会话数据原样隔离、不读取或删除。
* **studio:** 模型启用配置及设置快照由 disabled_models/disabledModels 替换为 model_enabled_overrides/modelEnabledOverrides；schema 26 配置通过启动迁移保留已有禁用选择。

### Bug Fixes

* **studio:** 对齐账号页视觉并修复套餐品牌标识 ([#183](https://github.com/ZR233/anywork/issues/183)) ([f3f7ffd](https://github.com/ZR233/anywork/commit/f3f7ffd59edfe3aeecfd962e2f1948fe295a22d5))
* **studio:** 支持手动启用线上未列出的内置模型 ([#185](https://github.com/ZR233/anywork/issues/185)) ([f82678f](https://github.com/ZR233/anywork/commit/f82678f00835f14a1dc56548631a5ad47a8344d6))
* **studio:** 解耦工作树身份与当前分支 ([#189](https://github.com/ZR233/anywork/issues/189)) ([3b4d8fa](https://github.com/ZR233/anywork/commit/3b4d8fac5c263fad832b21849e09b73a16f87d72)), closes [#180](https://github.com/ZR233/anywork/issues/180)


### Refactoring

* **storage:** 统一 v2 会话历史与生产者载荷格式 ([#188](https://github.com/ZR233/anywork/issues/188)) ([2f94d1f](https://github.com/ZR233/anywork/commit/2f94d1f35fb759103afbc58a7131ed390116bab5))

## [6.30.0](https://github.com/ZR233/anywork/compare/v6.29.0...v6.30.0) (2026-10-27)


### Features

* **model:** 增加 GPT-6.1 Terra 支持 ([#181](https://github.com/ZR233/anywork/issues/181)) ([c51e572](https://github.com/ZR233/anywork/commit/c51e572425a63a2c1a43ca0287ae0a19292dbe93))

## [6.29.0](https://github.com/ZR233/anywork/compare/v6.28.0...v6.29.0) (2026-10-26)


### ⚠ BREAKING CHANGES

* **studio:** 账号 SDK/FRB 改用独立领域端口和窄命令；HTTP 账号创建/修改迁移至 POST/PATCH /api/v1/accounts，删除旧 PUT /api/v1/settings/account。调用方需同步升级；用户配置与凭据保留，用量持久化显式迁移。
* **studio:** 归档不再删除资源，取消归档不再重建；Recovery 新增 inspection 和 nullable 变更事实，原生远端执行升级为类型化错误。租约 schema 2→3 保留原数据并退役自动重建授权。

### Bug Fixes

* **studio:** 分离会话归档与工作树清理 ([#177](https://github.com/ZR233/anywork/issues/177)) ([7aa6ee0](https://github.com/ZR233/anywork/commit/7aa6ee04bb60551ccaf0e7de345803f9d30b9230)), closes [#176](https://github.com/ZR233/anywork/issues/176)
* **studio:** 统一用户中断与插入消息的中性提示 ([#174](https://github.com/ZR233/anywork/issues/174)) ([a9e4e80](https://github.com/ZR233/anywork/commit/a9e4e807ee6dd891378fc89d60ebd25f846d9b87))


### Refactoring

* **studio:** 按领域重构账号管理并支持纯视图预览 ([#179](https://github.com/ZR233/anywork/issues/179)) ([0a02140](https://github.com/ZR233/anywork/commit/0a02140dafe4b7baa094e1e02f0cc6ef7376b848)), closes [#168](https://github.com/ZR233/anywork/issues/168)

## [6.28.0](https://github.com/ZR233/anywork/compare/v6.27.0...v6.28.0) (2026-10-26)


### ⚠ BREAKING CHANGES

* **studio:** core 显式 SQLite 迁移入口的转换回调新增 'static 约束；SessionStoreError 新增 MigrationRequired 与 Migration 变体，调用方需更新穷尽匹配。
* **studio:** newThread 附件准入上下文删除 mode，改为必填 route（accountId、modelId、effort）；调用方须发送完整模型路由。

### Bug Fixes

* **studio:** 使用智谱官网 Z 标识替换账号图标 ([#169](https://github.com/ZR233/anywork/issues/169)) ([52db463](https://github.com/ZR233/anywork/commit/52db463eb12263b635cbbe8cbe2789bfecf2124f))
* **studio:** 修复附件准入模型与拒绝提示 ([#165](https://github.com/ZR233/anywork/issues/165)) ([5802582](https://github.com/ZR233/anywork/commit/58025822c2c8b5a4c871df332035849f28f88339)), closes [#164](https://github.com/ZR233/anywork/issues/164)
* **studio:** 统一 SQLite 迁移并修复升级后会话加载 ([#171](https://github.com/ZR233/anywork/issues/171)) ([409de85](https://github.com/ZR233/anywork/commit/409de85262b8f4fca631249c45ffe113e9d7d7c5))
* **studio:** 避免 Windows 安装器限制命令目录链接 ([#170](https://github.com/ZR233/anywork/issues/170)) ([54f03be](https://github.com/ZR233/anywork/commit/54f03be0409a49ce00b5187e7245ebc99910431d))

## [6.27.0](https://github.com/ZR233/anywork/compare/v6.26.0...v6.27.0) (2026-10-26)


### ⚠ BREAKING CHANGES

* **studio:** 停止命令统一使用 expectedExecutionId，移除旧无条件及仅轮次停止入口；交互决议绑定主会话与原请求版本，传输类型同步增加继续回查和历史来源字段。
* **studio:** 删除旧 Client/FRB ModelPerformance 入口及聚合 StudioStateSnapshot 模型性能字段，消费者改用独立 statistics 契约；不改变持久化格式。
* **studio:** 删除公开 StudioRole 与 StudioConfig::resolve_role； system_profile_ids/is_system_profile_id 改为返回 Result，调用方必须处理声明验证错误， 系统 child 使用 resolve_profile_route 解析有效路由。当前指令快照表示升级为 v3， v1/v2 仅在恢复迁移边界保全升级；不需删除历史库或重置用户配置。
* **model:** CompletionRequest.instructions 和 builder instructions/maybe_instructions 已移除，改用 Option<SystemPrompt> 与 system_prompt/maybe_system_prompt。ModelTurnRequest::with_instructions 改为 with_system_prompt(SystemPrompt)。请求固定 body、参数 wire、native options 不再接受顶层 instructions；调用方须使用类型化入口，不提供旧接口别名。
* **studio:** 移除账号 pricing_mode/pricingEnabled 估算开关，以 billingKind=noCharge 声明不计费；schema 26 保全升级且不将旧关闭估算解释为免费。创建账号使用 initialBillingKind，已有账号使用计费类别窄命令。历史费用不重算，新增不计费账单使用升级后的持久化载荷版本。
* **studio:** ACP 现役配置与保存 API 移除 program/args，仅执行固定版本的完整受管安装；旧 schema 经备份迁移保留账号身份及无关数据，不执行旧自定义路径。
* **skills:** SkillProvider 实现须提供 discovery_identity；ThreadSkillTool::new 与 StudioThreadTools::with_skills 改为接收 SkillDiscoverySources，可通过 catalog.discovery_sources() 获取。移除无来源的 FrozenSkillCatalog::empty。工具 wire schema 和持久化格式不变。
* **studio:** instruction 模块收为内部并删除旧 ExecutionInstructionProfile、InstructionProfile、InstructionBundle 旁路。AgentControlKind::declaration 现在接受 &[AgentSpawnProfile] 并返回 Result<Option<ToolSpec>, AgentSpawnSchemaError>；StudioThreadAssembler::agent_control_tools 接受 &AgentProfilesSnapshot。StudioThreadSpec.agent_controls 改为 owned Vec<Registration>，ThreadPreparation 不再 Clone；AgentProfileCatalog 私有扫描事实不再允许旧外部 struct literal。启用协作控制但缺 Profile service 时显式报错，不再回退通用 schema。仓库内调用方已迁移，GUI/HTTP 请求形状保持不变。
* **studio:** RemoveAccountModelRequest/removeAccountModel 现在要求稳定且非空的 operationId；模型启用及计费窄命令同样要求该字段。外部调用方须传入操作身份并校验原样回执，明确 CAS 拒绝后的同意图重试保持该 ID，Unknown 结果不得自动重放。创建会话的分发 mode/preference 仍可分别省略并继承默认。

### Features

* **studio:** 公共系统提示词交流语言跟随用户 ([#158](https://github.com/ZR233/anywork/issues/158)) ([c0dc34d](https://github.com/ZR233/anywork/commit/c0dc34da73688398bee8c4bb71d1fde9cc683f76))
* **studio:** 支持固定 Antigravity 1.4.1 受管安装与登录 ([#143](https://github.com/ZR233/anywork/issues/143)) ([6da843d](https://github.com/ZR233/anywork/commit/6da843d0c6827c83222b0e558f4576e1f40c0d21))
* **studio:** 支持子代理自动选模与最终任务评价 ([#146](https://github.com/ZR233/anywork/issues/146)) ([0226f80](https://github.com/ZR233/anywork/commit/0226f8060a6af8a778ac8685633707b497c8c8a2))
* **studio:** 机器人会话工具支持跨会话交互决议 ([#152](https://github.com/ZR233/anywork/issues/152)) ([891aa67](https://github.com/ZR233/anywork/commit/891aa67449feff81c74deffe37dded9614fc6dbd))
* **studio:** 统一 Agent 定义与飞书 Markdown 流式卡片 ([#145](https://github.com/ZR233/anywork/issues/145)) ([809ed17](https://github.com/ZR233/anywork/commit/809ed172e0b570bd912a1a177e4e85950a288b7d))
* **studio:** 统一会话停止继续与子智能体调度 ([#163](https://github.com/ZR233/anywork/issues/163)) ([9757f13](https://github.com/ZR233/anywork/commit/9757f1315e2f925661c3d05fa02d706c0544d135))


### Bug Fixes

* **model:** 统一系统提示词分发与缓存安全更新 ([#154](https://github.com/ZR233/anywork/issues/154)) ([96f5c95](https://github.com/ZR233/anywork/commit/96f5c95d947285ea4c12ef67650fe28714f56436))
* **skills:** 按调用刷新技能目录并保持来源授权稳定 ([#149](https://github.com/ZR233/anywork/issues/149)) ([ba703ab](https://github.com/ZR233/anywork/commit/ba703abb9e99055737c0ebe082c44e9cfed5da0a))
* **studio:** 完善子代理分发上限指引与列表完整性 ([#159](https://github.com/ZR233/anywork/issues/159)) ([466bc5f](https://github.com/ZR233/anywork/commit/466bc5f45b581a1015606cb496c9b1f26f96eb75))
* **studio:** 明确子代理未交付时等待规则 ([ad4b206](https://github.com/ZR233/anywork/commit/ad4b20645260ed873e2673ecb0ec3b9ef850ea81))
* **studio:** 统一不计费账号语义并优化自动分发经济策略 ([#153](https://github.com/ZR233/anywork/issues/153)) ([e8805af](https://github.com/ZR233/anywork/commit/e8805afd77b0d4a6d1ef94346946266cfc005de0))


### Refactoring

* **studio:** 内置 Agent 声明改为代码结构体 ([#157](https://github.com/ZR233/anywork/issues/157)) ([b42bc42](https://github.com/ZR233/anywork/commit/b42bc42f9a3444762bbdbed273f05249667f4258))
* **studio:** 将设置统计页重构为独立模块 ([#160](https://github.com/ZR233/anywork/issues/160)) ([3b5ee70](https://github.com/ZR233/anywork/commit/3b5ee70abcb39994ba0c095a85e2a5faed50cf89))
* **studio:** 统一所有 Agent 的声明、冻结与扩展入口 ([#155](https://github.com/ZR233/anywork/issues/155)) ([5134f2e](https://github.com/ZR233/anywork/commit/5134f2e1bdbef139ce833e0c43ac2961890fad4b))

## [6.26.0](https://github.com/ZR233/anywork/compare/v6.25.0...v6.26.0) (2026-10-22)


### Features

* **studio:** 重构飞书机器人界面并支持跨会话协作 ([#138](https://github.com/ZR233/anywork/issues/138)) ([322b04a](https://github.com/ZR233/anywork/commit/322b04ae669c02dc273029fd42de268aa63dc07f))

## [6.25.0](https://github.com/ZR233/anywork/compare/v6.24.0...v6.25.0) (2026-10-22)


### ⚠ BREAKING CHANGES

* **remote:** unify resilient SSH operations over one HTTP/2 connection ([#140](https://github.com/ZR233/anywork/issues/140))

### Bug Fixes

* **remote:** unify resilient SSH operations over one HTTP/2 connection ([#140](https://github.com/ZR233/anywork/issues/140)) ([80a51e7](https://github.com/ZR233/anywork/commit/80a51e78b9e37ba90e4206c30a5afaf7af54013c))
* **studio:** 加宽居中会话并按需显示滚动条 ([#134](https://github.com/ZR233/anywork/issues/134)) ([b3f22b8](https://github.com/ZR233/anywork/commit/b3f22b8f651816851852582a10a970fe25af3ae6))
* **studio:** 统一 Timeline 正文读取入口为单行活动行 ([#133](https://github.com/ZR233/anywork/issues/133)) ([5d5e71a](https://github.com/ZR233/anywork/commit/5d5e71aeea4149653faf96540e66f57fea104bda))
* **studio:** 统计页不再展示保存中状态行 ([#137](https://github.com/ZR233/anywork/issues/137)) ([436f422](https://github.com/ZR233/anywork/commit/436f42210e34aaecf633006612cb39def2f3784d))

## [6.24.0](https://github.com/ZR233/anywork/compare/v6.23.0...v6.24.0) (2026-10-21)


### ⚠ BREAKING CHANGES

* **studio:** 实时/Turn 速度耗时字段由 decodeMillis/turnDecodeMillis 改为 responseMillis/turnResponseMillis；InferenceTiming 总响应使用 responseMillis，首字与首字后耗时及平均首字可空，汇总新增独立 ttftSampleCount。
* **studio:** Studio 更新安装接口替换为准备操作及完成确认，退出接口改为类型化意图并返回独立关停报告与安装交接结果；调用方需使用新接口。

### Bug Fixes

* **studio:** 优化 Timeline 长 Markdown 内容换行与排版 ([#123](https://github.com/ZR233/anywork/issues/123)) ([1952c66](https://github.com/ZR233/anywork/commit/1952c66efe57271ebb419a4084c97ee27ac844cb))
* **studio:** 允许停止执行后在活动工作流中切换模型 ([#126](https://github.com/ZR233/anywork/issues/126)) ([f611370](https://github.com/ZR233/anywork/commit/f61137081e588dfd2060b9dfce634287d009eb1d))
* **studio:** 统一技能活动展示并重置压缩后的技能状态 ([#129](https://github.com/ZR233/anywork/issues/129)) ([e979186](https://github.com/ZR233/anywork/commit/e979186b2fcf2b55f6a5a34abce57dc3999b25ad))
* **studio:** 统一更新退出流程并完善进度反馈 ([#127](https://github.com/ZR233/anywork/issues/127)) ([acf728e](https://github.com/ZR233/anywork/commit/acf728e75f62a5ffddbb119bdf6b62dcd5491a06))
* **studio:** 统一词元吞吐与响应计时语义 ([#128](https://github.com/ZR233/anywork/issues/128)) ([ce8f226](https://github.com/ZR233/anywork/commit/ce8f2268a07b35543fd68e392691e56495a57612))

## [6.23.0](https://github.com/ZR233/anywork/compare/v6.22.0...v6.23.0) (2026-10-20)


### ⚠ BREAKING CHANGES

* **studio:** Rust 调用方须将 AttachmentRecord.storage_path 改为 blob_relative_path，并通过存储层读取附件。磁盘序列化字段仍为 storagePath，已有附件与历史数据保持不变。
* **studio:** StudioPaths、StudioThreadSpec、WorkspaceFileBackend 及远端归档装配接口已更新；新写入使用项目分组的数据布局与 .anywork/sessions 执行目录。已有 v2 数据自动保全迁移，不保留旧平铺路径作为正常读写入口。

### Features

* **studio:** 按项目组织会话存储与临时文件 ([#115](https://github.com/ZR233/anywork/issues/115)) ([dc570be](https://github.com/ZR233/anywork/commit/dc570be568d149e21810c578d49eb3594bace35c))
* **tool:** 生图工具异步等待与图片展示卡片 ([#112](https://github.com/ZR233/anywork/issues/112)) ([178a41f](https://github.com/ZR233/anywork/commit/178a41f6781b53c5ec05ea7c53d36d13587b4ed4))


### Bug Fixes

* **studio:** 统一存储路径语义并修复图片提交 ([3637c71](https://github.com/ZR233/anywork/commit/3637c7187b0fbd6b65bf9d9e6381f1aa34b8bcc0))
* **studio:** 统一时间线活动组样式与耗时摘要 ([#122](https://github.com/ZR233/anywork/issues/122)) ([5883ba0](https://github.com/ZR233/anywork/commit/5883ba00f451604d727335b5ad4c3c028c7b62ea))

## [6.22.0](https://github.com/ZR233/anywork/compare/v6.21.0...v6.22.0) (2026-10-20)


### ⚠ BREAKING CHANGES

* **studio:** Account catalog schema 16 publishes the resolved context policy; consumers must use its final auto_compact_limit and availability instead of the removed candidate threshold fields and helpers.
* **studio:** StudioTransport.startNewThread 返回 typed 事件流；FRB 创建入口使用 typed request 和 StreamSink；runtime 创建命令增加可选进度 observer。仓库内消费者和生成绑定已同步迁移。
* **agent-runtime:** TaskAccess::wait 增加显式 timeout: Duration 参数，TaskWaitSnapshot 新增 timed_out，ThreadError 新增 InvalidWaitTimeout。调用方需同步迁移签名和穷尽匹配，不再依赖工具层独立超时回退。
* **studio:** 模型接入配置和公共接口的 Provider/Preset 改为 Account/AccountTemplate，路由使用 account_id/model_id，协议适配、Wire API 和连接方式正交。现行接口不保留旧业务别名；旧配置和 v2 载荷仅在明确版本迁移边界读取。

### Features

* **studio:** 展示新会话环境准备进度 ([#119](https://github.com/ZR233/anywork/issues/119)) ([305cf2c](https://github.com/ZR233/anywork/commit/305cf2c50bf0cd819ba9904965512556c16aab90))


### Bug Fixes

* **agent-runtime:** 统一等待通知语义并改进等待界面 ([#111](https://github.com/ZR233/anywork/issues/111)) ([8247241](https://github.com/ZR233/anywork/commit/824724165a99c30ec28e5f90e734aa6abfc64c91))
* **studio:** 修复旧冻结 Profile 恢复时的协议错误 ([f6cb327](https://github.com/ZR233/anywork/commit/f6cb327ceb3416dca181790575711588571d3ec7))
* **studio:** 按数据目录保持单例并唤醒已有窗口 ([#117](https://github.com/ZR233/anywork/issues/117)) ([7200c36](https://github.com/ZR233/anywork/commit/7200c369bf5b67589fa00410c68d3e6669e35b2f))
* **studio:** 统一代码与界面字体 ([#116](https://github.com/ZR233/anywork/issues/116)) ([7c09b09](https://github.com/ZR233/anywork/commit/7c09b096ec92b2ee77185259adc94f4a4f74393b))
* **studio:** 统一模型上下文策略并支持手动压缩 ([#118](https://github.com/ZR233/anywork/issues/118)) ([23dc4e8](https://github.com/ZR233/anywork/commit/23dc4e87a7fa71ea88be719b676292a76426557f))


### Refactoring

* **studio:** 统一账号模型身份与协议分层 ([#113](https://github.com/ZR233/anywork/issues/113)) ([981e246](https://github.com/ZR233/anywork/commit/981e24671bb56b450ffa98f31c245c638e009c08))

## [6.21.0](https://github.com/ZR233/anywork/compare/v6.20.0...v6.21.0) (2026-10-19)


### ⚠ BREAKING CHANGES

* **studio:** 用 pl_protocol::ThreadModeDefinition 替换 ThreadModeRegistration；ContextPreparation::Prepared 增加 excluded_tool_ids，所有项目内消费者与生成绑定已同步迁移。
* **studio:** Studio 的 turnCompletionTokens/turnDecodeMillis 表示最近已有有效样本的 Turn 聚合，新 Turn 在首个有效样本前保留旧对。消费者如需当前未完成调用的计量应读取独立 liveUsage，不能把保持值当作该调用的新测量。

### Features

* **studio:** 实现工作模式编辑器与可恢复的自定义工作流 ([#108](https://github.com/ZR233/anywork/issues/108)) ([70b0137](https://github.com/ZR233/anywork/commit/70b0137b5c98de7d4cf71ba264c6246a69f269d4))


### Bug Fixes

* **studio:** 修复简洁模式模型请求预览的工具约束 ([#109](https://github.com/ZR233/anywork/issues/109)) ([37b9b59](https://github.com/ZR233/anywork/commit/37b9b59dc162096498f08cc45bc84a223674f1d7))
* **studio:** 修复词元速率与状态栏观察隔离 ([7c6b4d4](https://github.com/ZR233/anywork/commit/7c6b4d42973a9aa421fe571785c18daa9e3a935a))
* **studio:** 按视口加载历史并隔离会话分页 ([#110](https://github.com/ZR233/anywork/issues/110)) ([793653b](https://github.com/ZR233/anywork/commit/793653b780642afe6306dfe6b2e043200edb956c))

## [6.20.0](https://github.com/ZR233/anywork/compare/v6.19.0...v6.20.0) (2026-10-19)


### ⚠ BREAKING CHANGES

* **studio:** 模型对象与操作改用 model_id/modelId；有效模型查询增加可选 ModelType 参数；配置 schema 升为 22，目录协议升为 14。
* **studio:** Timeline 读取 DTO 新增类型化 source；HTTP/FRB 与 Client 消费方需同步适配。canonical 调用和恢复提示仍逐条持久化，数据库 schema 与保存格式不变。

### Bug Fixes

* **studio:** 按活动分组折叠 Timeline 并合并连续图片与重连提示 ([#105](https://github.com/ZR233/anywork/issues/105)) ([51572f5](https://github.com/ZR233/anywork/commit/51572f5491c7773f946974ef44bae0a170bfb212))
* **studio:** 统一模型目录并按文本资格筛选模型 ([6f2a935](https://github.com/ZR233/anywork/commit/6f2a935dacee79b14fa66fe154441f74e726aa91))

## [6.19.0](https://github.com/ZR233/anywork/compare/v6.18.0...v6.19.0) (2026-10-19)


### ⚠ BREAKING CHANGES

* **studio:** Remove ChatView/window/focus reading APIs and compatibility aliases. Consumers must migrate to typed Timeline page, bounded tail, and versioned detail interfaces. Existing user data is not deleted.
* **studio:** ContextPreparationRequest 新增 turn_input 字段，构造该公开请求的调用方须提供尚未消费的发起输入或 None；gui_tool_scroll_script 新增 resource_lifecycle 参数。
* **studio:** pl-provider-fixture 的 gui_tool_scroll_script 需要显式传入工作区是否使用 PowerShell，调用方须依据命令执行宿主选择。
* **studio:** RemoteClient::spawn_process 返回 ManagedCommand，删除 RemoteProcessTransport、terminate_process 和 Backpressure；ThreadSnapshot 增加仅运行期 tool_cleanup；StudioThreadSpec 增加 preparation_guard，ThreadAssemblyError::Cleanup 使用嵌套装配错误；LspHostBackend 必须声明 path_style。调用方须使用统一命令取消与等待，并按文件所属宿主处理路径。
* **studio:** ModelUsageBinding 等公开结构体新增 max_context_window 与 auto_compact_limit 可选字段，外部结构体字面量构造方需补齐字段；原生 bridge 与 Dart 生成物需配套升级。状态读数改为仅悬浮，不再支持点击固定详情。
* **studio:** provider catalog schema 升到 12，ModelDescriptor 必须携带 origin； RefreshModelCatalogRequest 与手动刷新链路不再存在。
* **studio:** 用官方 Search & Fetch 接口重构 DeepSeek 联网搜索

### Features

* **studio:** Windows 关闭窗口隐藏到系统托盘 ([#103](https://github.com/ZR233/anywork/issues/103)) ([ae1381a](https://github.com/ZR233/anywork/commit/ae1381ac39402231fd71961039b81eab15867c0c))
* **studio:** 优化时间线问答历史回执展示 ([#98](https://github.com/ZR233/anywork/issues/98)) ([83be0d1](https://github.com/ZR233/anywork/commit/83be0d187db2ed6071946362f2ee744ba38c58e3))
* **studio:** 模型目录在线同步权威化与手动模型分组删除 ([#96](https://github.com/ZR233/anywork/issues/96)) ([e43731d](https://github.com/ZR233/anywork/commit/e43731d649dd9f0f80e39376a0a0669565b7f74c))
* **studio:** 重构计划工作区与可展开确认回执 ([#100](https://github.com/ZR233/anywork/issues/100)) ([a79118f](https://github.com/ZR233/anywork/commit/a79118f7d12ca0762f8d1bb15db0ff93086ae699))


### Bug Fixes

* **model:** 兼容真实在线目录并排除非对话模型 ([#97](https://github.com/ZR233/anywork/issues/97)) ([c04213e](https://github.com/ZR233/anywork/commit/c04213e2edff97c37197063519081973ec83a80a))
* **model:** 在线模型参数优先并收敛冲突的继承声明 ([#99](https://github.com/ZR233/anywork/issues/99)) ([d0a5454](https://github.com/ZR233/anywork/commit/d0a5454f4b555525553407f7065139735a2d4855))
* **studio:** 优化上下文进度与只读悬浮详情 ([#101](https://github.com/ZR233/anywork/issues/101)) ([22ea0f6](https://github.com/ZR233/anywork/commit/22ea0f6d767af9aa54fa70097c223c46953f0ef2))
* **studio:** 使用 flutter_chat_ui 重构 Timeline 与分页内容源 ([#104](https://github.com/ZR233/anywork/issues/104)) ([1d3ee0d](https://github.com/ZR233/anywork/commit/1d3ee0de7ac0595d7c91108fbfadd6f8dcdb4df9))
* **studio:** 修复子会话性能样本漏记 ([876bdf7](https://github.com/ZR233/anywork/commit/876bdf7162e9d8c09233c91a06cbca20dde7aa14))
* **studio:** 将工作流启动收束到真实根用户输入 ([3a9e9f5](https://github.com/ZR233/anywork/commit/3a9e9f5ebf28f9867090a3fddc5b58767322ec70))
* **studio:** 按执行宿主生成远程验收命令 ([24e678c](https://github.com/ZR233/anywork/commit/24e678c083beac6f69714815fa0964f93dd41800))
* **studio:** 收束远程请求与会话资源生命周期 ([4607621](https://github.com/ZR233/anywork/commit/4607621632ec4c92f09b15378b710b9a8f3e1f6b))


### Refactoring

* **studio:** 用官方 Search & Fetch 接口重构 DeepSeek 联网搜索 ([55e22f9](https://github.com/ZR233/anywork/commit/55e22f9da51ffccf7496a6519aa86a2c71823f66))

## [6.18.0](https://github.com/ZR233/anywork/compare/v6.17.0...v6.18.0) (2026-10-17)


### Features

* **studio:** 优化模型上下文压缩阈值 ([378ccd2](https://github.com/ZR233/anywork/commit/378ccd22e1f272cbb841a9c88297aa5fde3171b3))


### Bug Fixes

* **studio:** 优化远程项目连接为免密优先并按公布方式提示密码 ([11961b6](https://github.com/ZR233/anywork/commit/11961b6b45d9268243465b6c6c2d2523c173b0aa))


### Refactoring

* **studio:** 基于 flutter_chat_ui 重构 Timeline 并优化滑动窗口懒加载 ([#94](https://github.com/ZR233/anywork/issues/94)) ([dc59d50](https://github.com/ZR233/anywork/commit/dc59d504c17f1d82c23516766c98d72a85a0f2f2))

## [6.17.0](https://github.com/ZR233/anywork/compare/v6.16.0...v6.17.0) (2026-10-17)


### ⚠ BREAKING CHANGES

* **studio:** 移除 StudioUpdateCommand::RecoverAfterRestart，不再恢复 settings 中的派生更新状态。进程重启后重新检查清单，再复用并验证下载库管理的缓存。

### Bug Fixes

* **studio:** 优化会话打开方式菜单 ([e689d2a](https://github.com/ZR233/anywork/commit/e689d2a0eaed667e8488b4a913fec85c8afc8ddc))
* **studio:** 优化会话输入框键盘提交交互 ([4cf7de2](https://github.com/ZR233/anywork/commit/4cf7de2af17643393afa1239137f5a434b1a6336))
* **studio:** 修复 Windows Worktree 长路径清理 ([a6453b0](https://github.com/ZR233/anywork/commit/a6453b0d468a5b56eda15c4f8a0bc0a31ba9af9a))
* **studio:** 修复更新权限错误并支持断点续传 ([b3e6f15](https://github.com/ZR233/anywork/commit/b3e6f1526f926d1893af5c65c9ddcee90c75e37f))

## [6.16.0](https://github.com/ZR233/anywork/compare/v6.15.0...v6.16.0) (2026-10-17)


### ⚠ BREAKING CHANGES

* **studio:** 删除旧时间线分组和智能体事件类型、聊天控制器及 loadLatestHistory 接口。调用方使用类型化展示行与 Client 选择生命周期建立首窗。

### Bug Fixes

* **studio:** 修复时间线竞争并统一思考与工具折叠 ([0f9146b](https://github.com/ZR233/anywork/commit/0f9146ba9f36a72f4e2ff84a7decdd49a92847d9))

## [6.15.0](https://github.com/ZR233/anywork/compare/v6.14.0...v6.15.0) (2026-10-16)


### ⚠ BREAKING CHANGES

* **studio:** provider usage checks now require a provider ID across HTTP, FRB and Client. Replace POST /api/v1/runtime/provider-usage/check with POST /api/v1/runtime/provider-usage/{provider_id}/check and use AnyworkClient.providerUsageQueries for refresh actions.

### Features

* **studio:** 完善 SSH 远程主机配置、密码凭据保存与连接认证流程 ([#90](https://github.com/ZR233/anywork/issues/90)) ([f6499a5](https://github.com/ZR233/anywork/commit/f6499a5fd9e049a166267a7ca462670871c6dc43))
* **studio:** 支持查看已批准计划全文 ([59d6cd0](https://github.com/ZR233/anywork/commit/59d6cd0d2419bea0cb6dc911d88b5e49daff1295))


### Bug Fixes

* **studio:** 修复侧栏更多菜单无法打开 ([71e7836](https://github.com/ZR233/anywork/commit/71e78362b721e4218d8adcdba9145327d57fe71d))
* **studio:** 解耦供应商保存、MCP 与自动用量查询 ([36c1fcd](https://github.com/ZR233/anywork/commit/36c1fcdb584755e91800deb687e67af0f00e2296))

## [6.14.0](https://github.com/ZR233/anywork/compare/v6.13.0...v6.14.0) (2026-10-16)


### ⚠ BREAKING CHANGES

* **core:** CommandBackend 明确捕获所有权、精确成本和固定预算；快照及退出携带捕获回执。core SQLite schema 12 需显式离线迁移，SSH 客户端与 protocol 8 helper 需同步升级。

### Features

* **core:** 增加 Turn 准入租约与有界命令捕获 ([#86](https://github.com/ZR233/anywork/issues/86)) ([de4ad60](https://github.com/ZR233/anywork/commit/de4ad6095ace79eed68d5fc32f106f7f39971034))


### Bug Fixes

* **studio:** 优化 DeepSeek 余额卡片 ([500d605](https://github.com/ZR233/anywork/commit/500d605ce33dbfe9adbf2131ecc88c4421df4dba))
* **studio:** 保持会话词元速度快照 ([7b0ed2e](https://github.com/ZR233/anywork/commit/7b0ed2e3250d6b1435073092ccdcf1f793336a6b))
* **studio:** 修复 Windows 大窗口渲染卡顿 ([8501175](https://github.com/ZR233/anywork/commit/85011757db7d1f372f65a48b5fe4f906b61c3346))
* **studio:** 切换模型时自动选择思考强度 ([82e75c9](https://github.com/ZR233/anywork/commit/82e75c9bd967165ef617a1c7d226cf69e1d6d82a))
* **studio:** 将会话归档移入更多菜单 ([136c1c5](https://github.com/ZR233/anywork/commit/136c1c5ce972de34380aa2d7062f3697c9d14e9e))
* **studio:** 隔离 Timeline 会话渲染子树 ([85c1285](https://github.com/ZR233/anywork/commit/85c128557ddbde55e1fa83aebd70b78ff396553b))

## [6.13.0](https://github.com/ZR233/anywork/compare/v6.12.0...v6.13.0) (2026-10-15)


### ⚠ BREAKING CHANGES

* **studio:** anywork_client 不再导出 TimelineRow、TimelineRowType、TimelineRowProjector、 timelineRowsFromThreadItems、TimelineCommand、TimelineEvent、TimelineSession 及具体命令/事件 子类型；时间线行模型、命令与事件词汇表及渲染装配改由应用侧 anywork 提供。
* **studio:** Dart 业务入口迁入 anywork_client 公共 API，旧 provider 命令与资源 owner 已删除。Rust/FRB 命令使用稳定操作身份、完整目标与 typed receipt，调用方须同步升级。
* **studio:** 非输入界面不再提供 Studio 自建的 Ctrl+K、Ctrl+N、侧栏方向键和宽度方向键快捷键，菜单键盘遍历交由 Material 原生行为。
* **studio:** GUI 内部交互契约破坏性重构，无兼容层。行为变化： agent 切换菜单不再 hover/聚焦自动打开；设置表单选择器变为可输入 过滤的 DropdownMenu 字段；长菜单不再自动滚动到选中行（模型菜单 除外）；timeline 分页加载不受影响（零依赖共享菜单框架）。
* **studio:** FRB 契约移除 list_timeline_items/list_thread_turns/ read_timeline_item 与 ChatWindow 的 snapshot 语义；load/focus/ extend_latest/expand 返回 BridgeChatReceipt，窗口移动由 next 交付。 仓库外消费者按本说明迁移到唯一内容出口。
* **studio:** 前端状态架构破坏性重构，Dart 侧数据流契约以 design/25-frontend-state.md 为准；旧 StudioController/selector/reducer 公开入口全部移除，18/19 号设计文档的 Dart 侧契约已同步修订。

### Features

* **pl-model:** 增加 xAI Grok 服务商 ([1bceabf](https://github.com/ZR233/anywork/commit/1bceabf39cfe7ef77c64a18ae7727684b6d1c1ae))
* **studio:** 为聊天内容路径补逐事件观测与判定原因 ([2a0050b](https://github.com/ZR233/anywork/commit/2a0050b0731705492d8349f8c492f40a025f2abf))
* **studio:** 供应商界面接入品牌 logo ([27c0608](https://github.com/ZR233/anywork/commit/27c0608dc93ddb5ee98ed80c63f453052c1e2127))
* **studio:** 审查者采用被审代理工作区并允许 exec 审查 ([c529a6e](https://github.com/ZR233/anywork/commit/c529a6eac0fea99f069d378994e86c53b216f49a))


### Bug Fixes

* **studio:** 修复供应商 Logo 并清理重复焦点实现 ([440f3b6](https://github.com/ZR233/anywork/commit/440f3b6491df9d71d8fa0a0e09fd69c32e76aae5))
* **studio:** 修复思考强度菜单打开时的页面切换 ([3433076](https://github.com/ZR233/anywork/commit/3433076d0fdc64d05ad5490ef3070b01ce566bf5))
* **studio:** 修复新会话输入与选择器准入状态 ([39320e4](https://github.com/ZR233/anywork/commit/39320e4afd1f808e721adc1e6a15fb2564bb19c1))
* **studio:** 修复智能体切换菜单不渲染并对齐菜单行 ([a65c7c6](https://github.com/ZR233/anywork/commit/a65c7c65ae6044ecb6d74c6adf9759f73e5a2ac0))
* **studio:** 修复状态骨架审查问题 ([4bf2f90](https://github.com/ZR233/anywork/commit/4bf2f90e558e7ae3d2534f37ef3d60d279a2d32b))
* **studio:** 修复菜单焦点与选中文案收敛 ([3434549](https://github.com/ZR233/anywork/commit/34345493f6347ac10e8b7238f8f89d0357ad641e))
* **studio:** 修复菜单焦点与选中文案收敛 ([8581d10](https://github.com/ZR233/anywork/commit/8581d10174376bc5a8309aef65b7e1ad88327d4a))
* **studio:** 修复设置返回后的模式与思考强度同步 ([67d90ff](https://github.com/ZR233/anywork/commit/67d90ffb6bb429bab559a37dcf7eca32fb6f0d19))
* **studio:** 修复词元速度统计 ([a05c745](https://github.com/ZR233/anywork/commit/a05c745970167e82c1c54377765b8ef00ab0826d))
* **studio:** 修复陈旧的 riverpod 生成源哈希 ([e264cfe](https://github.com/ZR233/anywork/commit/e264cfe7b989519319bf5d0b54672c3dacd8471a))
* **studio:** 允许故障会话创建新的执行轮次 ([122cfac](https://github.com/ZR233/anywork/commit/122cfac43b838d3bfe71c604ba79af9f8e945f3d))
* **studio:** 内容绑定候选安装并在无法推进时停止重开 ([bff7cee](https://github.com/ZR233/anywork/commit/bff7cee6dd066f5ed7a1e3f280b77f2a3e6f1d32))
* **studio:** 分离阅读位置与窗口焦点并统一帧末校正调度 ([4e8bf3e](https://github.com/ZR233/anywork/commit/4e8bf3e512389a6c6b23a3a20412c349df730720))
* **studio:** 删除桥接层残留死代码修复 clippy CI ([c910f6d](https://github.com/ZR233/anywork/commit/c910f6d4701131b1a7ea84b51b0b4002f016f894))
* **studio:** 同步续接控制器生成文件 ([82fb97a](https://github.com/ZR233/anywork/commit/82fb97aee54bebc0d471c45453dc49bf09536f9f))
* **studio:** 推理摘要与展开正文只从分块派生 ([a2c8883](https://github.com/ZR233/anywork/commit/a2c88835192a79cc0e3b1ef83e0df6eed3cfb8ad))
* **studio:** 消除流式摘要闪动并稳定行状态几何 ([c55ba16](https://github.com/ZR233/anywork/commit/c55ba169c89af944a7577d32435f697d13afb8a7))
* **studio:** 移除思考强度选项图标 ([61daceb](https://github.com/ZR233/anywork/commit/61daceba1040ddb7fe1248990a250fda44564414))
* **studio:** 终止自动补页循环并隔离旧绑定清理 ([60d5652](https://github.com/ZR233/anywork/commit/60d5652c7b860156414ed8acb7e342fc92c8ff61))
* **studio:** 绑定退休时确定收束在途窗口操作 ([21096d2](https://github.com/ZR233/anywork/commit/21096d2c47c89684c77f6bac14621d55d0f570a8))
* **studio:** 让会话选择器验收脚本可运行并消除断言竞态 ([690c8f5](https://github.com/ZR233/anywork/commit/690c8f5c2d1eaeff4ad5a9ab03bdaecb49996309))
* **studio:** 让模式与思考强度只由 canonical 帧收敛 ([11fd72b](https://github.com/ZR233/anywork/commit/11fd72b974255f5986980c32f3d17dae078a75a6))
* **studio:** 让模式与思考强度由 canonical 事实收敛 ([ba995a8](https://github.com/ZR233/anywork/commit/ba995a8c277a3ff2de6044ad1bde31d3be89779d))
* **studio:** 让窗口操作回执使用窗口交付版本 ([ca170c6](https://github.com/ZR233/anywork/commit/ca170c64c6129ac5e079dae567dbf62b2901764b))
* **studio:** 防止会话租约抖动导致时间线闪烁 ([e696ebe](https://github.com/ZR233/anywork/commit/e696ebeb3e71c0902fc1e7babae814ef5fa3b01f))
* **studio:** 隐藏会话权限选项并固定完全访问 ([b95d938](https://github.com/ZR233/anywork/commit/b95d938d18ccecb479c57dd88375aba02cd0b284))


### Performance

* **studio:** 行级复用显示投影并去掉推理全文拼接 ([6ad6641](https://github.com/ZR233/anywork/commit/6ad6641db9e2eae1d45e23942244d07460210016))


### Refactoring

* **studio:** 以 flutter_chat_ui 替换自研时间线渲染层 ([179da84](https://github.com/ZR233/anywork/commit/179da84b26cbeca7bf53dca3cc61bd3e7174b500))
* **studio:** 将客户端资源与 FRB、Riverpod 解耦 ([919d3d5](https://github.com/ZR233/anywork/commit/919d3d5224d5d6bc0ffd90a5ec6a60db37b019b1))
* **studio:** 搭建前端状态分层骨架 ([c7dbcb8](https://github.com/ZR233/anywork/commit/c7dbcb8499047a5c4d61bf59d3c55a321561c181))
* **studio:** 界面菜单与表单选择全面切换 Material 原生组件 ([d29e8f3](https://github.com/ZR233/anywork/commit/d29e8f3ed573c76d1d50796b4c66d7a4c71a786c))
* **studio:** 聊天内容收敛到唯一 ChatView 出口 ([5a8210f](https://github.com/ZR233/anywork/commit/5a8210f3525cc9eb7da7eb3f6f5dcf9815e14cef))
* **studio:** 重构前端状态架构为 Bridge-store-lane 单向数据流 ([7cd1634](https://github.com/ZR233/anywork/commit/7cd16347bf58948fce3efd58107512fecf91440d))

## [6.12.0](https://github.com/ZR233/pure-lang/compare/v6.11.0...v6.12.0) (2026-10-11)


### ⚠ BREAKING CHANGES

* **studio:** 拆分设置配置与模型目录协议，并按 typed mutation 重建 Studio 同步边界。

### Bug Fixes

* **pl-model:** 缩小模型调用失败错误 ([9312e32](https://github.com/ZR233/pure-lang/commit/9312e32c71271733c37b4256596c5cf8d826a555))
* **studio:** 修复实时用量投影与事件 owner 新鲜度 ([dbaee49](https://github.com/ZR233/pure-lang/commit/dbaee4977b4a8d3acaff26daedb24f2779c6787d))
* **studio:** 统一实时状态流并修复界面刷新 ([a8f4f14](https://github.com/ZR233/pure-lang/commit/a8f4f14093d85a0240efa5788bb9d66e50c20c0e))
* **studio:** 隔离实时用量世代并修复运行时视图相等性 ([65a7aeb](https://github.com/ZR233/pure-lang/commit/65a7aeb90ce52b928c330c1c48f1f306816058d2))


### Refactoring

* **studio:** 分离设置同步与会话展示状态 ([51341c5](https://github.com/ZR233/pure-lang/commit/51341c5dfe16a8b0547f4cf10985876204fea131))
* **studio:** 收敛设置数据层与导航生命周期 ([16b1481](https://github.com/ZR233/pure-lang/commit/16b1481ad507e98575ede765aae53aba603da970))

## [6.11.0](https://github.com/ZR233/pure-lang/compare/v6.10.0...v6.11.0) (2026-10-10)


### Bug Fixes

* **studio:** 保留设置往返后的会话配置草稿 ([5f47fcf](https://github.com/ZR233/pure-lang/commit/5f47fcf9d6d6d0340f39ad2a538ee7c5640670b6))


### Refactoring

* **studio:** 分离设置同步与会话展示状态 ([d7b9bb2](https://github.com/ZR233/pure-lang/commit/d7b9bb2142e5e96c009cd52be025ed5d1898f711))

## [6.10.0](https://github.com/ZR233/pure-lang/compare/v6.9.0...v6.10.0) (2026-10-10)


### Bug Fixes

* **studio:** 保留设置往返后的新会话草稿 ([4e22545](https://github.com/ZR233/pure-lang/commit/4e225453b5f8e5ae824612a5a6bcc083a0c0cb9b))


### Refactoring

* **studio:** 使用栈式导航保留会话状态 ([17de5e2](https://github.com/ZR233/pure-lang/commit/17de5e265223b0da0c73db989b6ac82fde03e221))
* **studio:** 规范页面路由层级与恢复 ([05eda83](https://github.com/ZR233/pure-lang/commit/05eda8338dd50e422b80d54b2595d5ea34314027))

## [6.9.0](https://github.com/ZR233/pure-lang/compare/v6.8.0...v6.9.0) (2026-10-09)


### Bug Fixes

* **build:** 由 Flutter 直接处理依赖锁错误 ([afe4df6](https://github.com/ZR233/pure-lang/commit/afe4df65b421580ff19be7a8f724d748468778ee))
* **studio:** 约束模型菜单布局 ([0898105](https://github.com/ZR233/pure-lang/commit/08981057342448b22545369f19904e3f1ffc315e))

## [6.8.0](https://github.com/ZR233/pure-lang/compare/v6.7.0...v6.8.0) (2026-10-09)


### Features

* **pl-model:** expose canonical attempt billing projection ([#79](https://github.com/ZR233/pure-lang/issues/79)) ([69a56ec](https://github.com/ZR233/pure-lang/commit/69a56ecc33f07ad62275b22f4ff1ced640a2bee6))


### Bug Fixes

* **build:** 修复 Flutter 依赖并发锁竞争 ([5341dcc](https://github.com/ZR233/pure-lang/commit/5341dccab71bcf513f936998acb5472ff40c14b5))
* **build:** 修复严格依赖校验与错误透传 ([6137692](https://github.com/ZR233/pure-lang/commit/6137692a028ce6e8ee2ff59987b08e1b7704f799))
* **studio:** enforce lockfiles during GUI builds ([b9e7e24](https://github.com/ZR233/pure-lang/commit/b9e7e2466d1ee4cb7c02297be49bc54b73996706))
* **studio:** 不阻塞设置返回并等待路由同步 ([15390e1](https://github.com/ZR233/pure-lang/commit/15390e12ff8629fa670dd78a66b60d3dcaa1ed1c))
* **studio:** 串行化设置写入并同步会话路由 ([c858325](https://github.com/ZR233/pure-lang/commit/c858325e0bdc7ff7b2d9dd90c66410a0983688e4))
* **studio:** 优化会话列表与悬浮详情布局 ([3dfaf9b](https://github.com/ZR233/pure-lang/commit/3dfaf9b1ce1ed51fc2b1a09ec30071364f9e51af))
* **studio:** 修复 Windows 启动黑框闪现 ([eb6dd72](https://github.com/ZR233/pure-lang/commit/eb6dd728a4f3cee50e146d1a1b8912a61b50300a))
* **studio:** 修复设置返回后的新会话路由同步 ([d016210](https://github.com/ZR233/pure-lang/commit/d016210d279eebe292e9bad0ba696b067ea495ec))
* **studio:** 构建 GUI 时复用锁定 Flutter 依赖 ([5d1d5cc](https://github.com/ZR233/pure-lang/commit/5d1d5ccf1426393cc7424350b692784614ee2792))
* **studio:** 稳定设置页模型选择导航 ([e207e39](https://github.com/ZR233/pure-lang/commit/e207e399381d611a18c6262ecede8ddf2631889a))


### Performance

* **studio:** 优化长会话滚动布局 ([035c291](https://github.com/ZR233/pure-lang/commit/035c2912df0477cf14a16b54149893f81ebf44ab))
* **studio:** 增量校验长正文缓存 ([a846bd8](https://github.com/ZR233/pure-lang/commit/a846bd8a126eebc0acf0fb8d0afed20325e75ca0))

## [6.7.0](https://github.com/ZR233/pure-lang/compare/v6.6.0...v6.7.0) (2026-10-09)


### ⚠ BREAKING CHANGES

* **studio:** 重构会话时间线滚动与事件会话
* **studio:** StudioRuntime::check_studio_update 现在要求取消句柄，更新状态联合新增 Ready。运行时、桥接与前端消费者须使用新的类型化契约。
* **studio:** Unscoped product subscriptions and startup polling APIs are removed. Consumers must use typed topic/scoped subscriptions and token-based startup progress streams.

### Features

* **studio:** scope live subscriptions and compact the session sidebar ([6f6f71d](https://github.com/ZR233/pure-lang/commit/6f6f71d4e60ba34a30b15a78feeb3366d15f4abc))
* **studio:** 启动自动下载更新并在关闭后安装 ([5e75f75](https://github.com/ZR233/pure-lang/commit/5e75f758e9f5091f7650dc04a21e971eb9dfb711))


### Bug Fixes

* **build:** 修复 Visual Studio 18 下构建 xtask 的调试记录错误 ([2bd4eee](https://github.com/ZR233/pure-lang/commit/2bd4eee1adebf516ca8272ec45b06193846ecace))
* **studio:** 修复滚动期间的锚点抢占 ([98383d0](https://github.com/ZR233/pure-lang/commit/98383d0bc0e220c7e8ba661832140d04123d1090))
* **studio:** 清除回到最新后的历史锚点 ([0b76cb0](https://github.com/ZR233/pure-lang/commit/0b76cb024eafaaa15bb49fb60eb02d8b5aff2eb1))


### Refactoring

* **studio:** 重构会话时间线滚动与事件会话 ([6a10578](https://github.com/ZR233/pure-lang/commit/6a10578b6b151246bf4009dc9710ea7ab0c47931))

## [6.6.0](https://github.com/ZR233/pure-lang/compare/v6.5.0...v6.6.0) (2026-10-08)


### Bug Fixes

* **studio:** 修复历史会话恢复、继续对话与 Windows 构建 ([974f91a](https://github.com/ZR233/pure-lang/commit/974f91af5914359dcd8cbdd87f553765b309f11b))
* **studio:** 修复在线模型目录下的配置保存 ([8f41be6](https://github.com/ZR233/pure-lang/commit/8f41be66bd10c9c557e5f6c178b29a36305c91ba))

## [6.5.0](https://github.com/ZR233/pure-lang/compare/v6.4.0...v6.5.0) (2026-10-07)


### ⚠ BREAKING CHANGES

* **agent-runtime:** ContextPreparation、ContextPreparationRequest、ModelUsageBinding 等公共契约升级；核心检查点迁移到版本 4，SQLite 会话版本 11，Studio 历史版本 6。既有 v2 历史与业务状态保留。

### Bug Fixes

* **agent-runtime:** 校验跨模型原生推理重放来源 ([a842d3e](https://github.com/ZR233/pure-lang/commit/a842d3edc6aba6694f6e4d18a25b0ae7bb77a239))
* **agent-runtime:** 重构上下文准备与缓存并恢复批准状态 ([953cf4d](https://github.com/ZR233/pure-lang/commit/953cf4dfa248f38b17b16feb23b13a368f6ab432))

## [6.4.0](https://github.com/ZR233/pure-lang/compare/v6.3.0...v6.4.0) (2026-10-07)


### Bug Fixes

* **ci:** 修复 Windows 发布构建失败 ([5fda76f](https://github.com/ZR233/pure-lang/commit/5fda76f4489ebcf9a3ee957a50fe0eb1bc226234))

## [6.3.0](https://github.com/ZR233/pure-lang/compare/v6.2.0...v6.3.0) (2026-10-06)


### ⚠ BREAKING CHANGES

* **studio:** 关闭桥接接口返回类型化ShutdownReport，调用方须区分NotStarted、Clean和Degraded，并消费未知或待保存状态；降级关闭不可启动更新安装器。
* **studio:** 搜索设置快照删除 selected 字段，分别展示各后端的生效状态。

### Bug Fixes

* **studio:** 修复多实例退出并并发收束关闭资源 ([c3ccc0b](https://github.com/ZR233/pure-lang/commit/c3ccc0b7e73244164fc25afa0bd203fbcd9e5bc3))
* **studio:** 修复应用更新检查与安装交接 ([86c87b3](https://github.com/ZR233/pure-lang/commit/86c87b3e52e60f4c2955a107c830d0fe86c6cb28))
* **studio:** 修复跨模型搜索与搜索配置同步 ([a95762b](https://github.com/ZR233/pure-lang/commit/a95762bdc00bb83ff9839c1f6169b1df7c4464ad))
* **studio:** 修复退出验收程序的 Windows 条件导入 ([d543ce3](https://github.com/ZR233/pure-lang/commit/d543ce3234d6b861c4eeaaec89684bd529a452bf))
* **studio:** 按平台限定本地辅助程序来源字段 ([9508d45](https://github.com/ZR233/pure-lang/commit/9508d45e37a62c85d359e73f3c575b9f8f97c67c))
* **studio:** 统一 GUI 列表弹出定位 ([0fee680](https://github.com/ZR233/pure-lang/commit/0fee6800eb43015f9745cdf258c12857243c7c5b))

## [6.2.0](https://github.com/ZR233/pure-lang/compare/v6.1.0...v6.2.0) (2026-10-04)


### ⚠ BREAKING CHANGES

* **agent-runtime:** 模型观察和展示身份接口新增恢复代次；TurnState::Failed 新增 可选模型失败事实；工具刷新诊断使用 ToolCatalog/Retry。调用方须同步新类型。 既有 v2 数据缺省为首次代次及无结构化失败事实，历史身份与正文保持不变。
* **studio:** Settings 快照及观察事件增加 modelCatalogRevision、effectiveModels 和 typed modelCatalog 状态；消费者须同步 typed DTO 和双水位 reducer。StudioConfig::default_config 改为返回 Result，移除 Default 以传播内置目录错误。
* **studio:** 内置模型目录与 Studio 模板构造接口改为返回 Result；调用方须传播目录装配错误，并从嵌入定义读取模型，不再使用旧的 OpenAI/DeepSeek slug 名单接口。

### Features

* **studio:** 完成 OpenAI 与 DeepSeek 动态模型目录 ([fc9d349](https://github.com/ZR233/pure-lang/commit/fc9d3498d80ffba11b69204c5c34cf556eabb831))


### Bug Fixes

* **agent-runtime:** 完善模型调用恢复并解除工具目录诊断的会话阻塞 ([35d4399](https://github.com/ZR233/pure-lang/commit/35d43998c2100fcecc210f2902da9dddeab864e0))
* **release:** 修复第三方声明的打包来源路径 ([a1671fe](https://github.com/ZR233/pure-lang/commit/a1671fe77d85f52a2424e46c46e4ee2c062efd8f))
* **release:** 解除不可恢复的旧草稿发布阻塞 ([ddce00c](https://github.com/ZR233/pure-lang/commit/ddce00c80fab9f61715c2926215fee43191cd5d6))
* **studio:** 修复 GPT-6.1 Sol 动态目录的视觉能力识别 ([1072e62](https://github.com/ZR233/pure-lang/commit/1072e629c4a9aa65ead507e1b1e67df9fc4e5ef6))
* **studio:** 参照 Codex 补全默认输入模态 ([ec27cc3](https://github.com/ZR233/pure-lang/commit/ec27cc356ca1038cbf7242082ebc704812840ca1))
* **studio:** 补全带 API 显示信息的旧模型缓存 ([b671eb4](https://github.com/ZR233/pure-lang/commit/b671eb41ad1f2cb330736fa826383beeb5556cbb))
* **studio:** 适配 Rust 1.99 并修复模型目录与 GUI 构建 ([c797cc9](https://github.com/ZR233/pure-lang/commit/c797cc9c7392d2595135957767a4d2543464e5d2))

## [6.1.0](https://github.com/ZR233/pure-lang/compare/v6.0.0...v6.1.0) (2026-10-03)


### ⚠ BREAKING CHANGES

* **agent-runtime:** CompletionResponse 增加 replay 字段；TextSummaryRequest 与 ModelCompactionRequest 使用完整 CompletionRequest prefix，summary_request 接收冻结前缀。公共 API 调用方须同步构造字段并通过 append_response 保留原生回放范围。
* **studio:** AgentWorkspace::project_writable_paths() 已移除，请改用 writable_paths()；目录写策略现在以实际 workspace root 而非 canonical Project root 为基准。worktree 根会话中共享 checkout 的 unrestricted/directory 子代理继承 confined 边界，不能再访问其他 checkout 或宿主路径。
* **remote:** SSH helper 协议由 v6 升至 v7，客户端与 helper 必须同步更新；旧协议不能混用。

### Bug Fixes

* **agent-runtime:** 修复完整会话回放与重启恢复 ([8b602f8](https://github.com/ZR233/pure-lang/commit/8b602f8c80263dd1e49a15cbd0304d005aab8865))
* **model:** 修复响应读取失败与上下文压缩中断恢复 ([616d461](https://github.com/ZR233/pure-lang/commit/616d461ccfd8f7abf936d20ff009c10154c6f23d))
* **remote:** 修复助手容量耗尽与通信阻塞 ([fdc998a](https://github.com/ZR233/pure-lang/commit/fdc998a6dcafd1c9329b81c4124032a4bd8c1a4f))
* **studio:** 修复 worktree 会话执行者写入边界 ([8cc2989](https://github.com/ZR233/pure-lang/commit/8cc298920b1fcc80239b1932defdf0fe3a345809))
* **studio:** 修复供应商预设切换与认证错误提示 ([ac309f7](https://github.com/ZR233/pure-lang/commit/ac309f732870a1a7c689e6a11b31e44125b37c91))

## [6.0.0](https://github.com/ZR233/pure-lang/compare/v5.0.0...v6.0.0) (2026-09-30)


### ⚠ BREAKING CHANGES

* **studio:** 删除分离的运行时构造与启动接口，调用方改用 StudioRuntime::initialize 或 initialize_with_observer 获取已就绪运行时。

### Bug Fixes

* **release:** 修复 Windows 安装程序简体中文界面 ([403c4a7](https://github.com/ZR233/pure-lang/commit/403c4a7eb5d2c2fb12f519cbbc7d11ca1fd8fe2f))
* **studio:** 统一初始化并恢复启动持久化故障 ([cd1d891](https://github.com/ZR233/pure-lang/commit/cd1d8914b41af907ef2b3db799dbf1a948763175))
* **studio:** 统一条目布局协调并优化图片展示 ([147f7f8](https://github.com/ZR233/pure-lang/commit/147f7f8049f1cbd460d6422af6de92b14c05a4d7))


### Documentation

* **studio:** 完善只读规划与并行探索协作提示 ([ce8aa2c](https://github.com/ZR233/pure-lang/commit/ce8aa2c61f3a5dda997f51e12f41d6b52a3ae276))

## [5.0.0](https://github.com/ZR233/pure-lang/compare/v4.0.0...v5.0.0) (2026-09-30)


### ⚠ BREAKING CHANGES

* **storage:** RequestAttempt 改为轻量执行记录，checkpoint 升级为新结构；旧持久化格式仅在显式迁移边界解码。
* **studio:** 删除 embedded-remote-helpers feature；桌面发布必须携带 data/remote-helper 资源，Rust 宿主通过 RemoteHelperSource 显式选择随包或外部来源。
* **pl-core:** ModelUsage adds total_tokens and ModelError.usage is now Box<ModelUsage>; update Rust struct literal consumers. Existing SQLite schema 8 databases require migration::migrate_to_current before opening.
* **pl-core:** migrate_v6 和 migrate_v7 不再是公开入口；调用方改用 migrate_to_current。
* **studio:** Thread model route updates now require expectedModelRouteRevision from the canonical modelRoute revision instead of expectedThreadRevision.
* **studio:** SSH remote protocol upgraded to v6; client and helper must be updated together.
* 移除 pl-tool 的 GitShellCredential、GitShellCommandRequest、git_shell_command、git_shell_credential_prelude 和 git_shell_retry_function；仓库外调用方需迁移到当前 Git 工具执行接口。
* 移除 pl-tool::attachment 和 pl-output::HeadTailBuffer 等废弃公共接口。
* **xtask:** 删除 cargo xtask build-rust-bridge；GUI 构建改用 cargo xtask build-gui，由其内部构建并注入 bridge。
* **studio:** Studio 会话采用 v2 存储布局，不导入旧版本会话；供应商配置与凭据关联保留。
* 重建公开 API 集成测试与本地模拟供应商
* **studio:** Studio sessions no longer expose complete journal-driven runtime snapshots; history and calls use independent SQLite stores and existing homes must pass the staged migration.
* **studio:** ThreadRuntimeUsage 使用 cacheUsage 替代 cacheHitRate 和 cacheMissTokens；Bridge 与 GUI 消费方须同步升级。
* **studio:** planner is reserved for the main agent route and is no longer a spawnable child profile.
* **model:** CompletionRequest 使用 AttachmentInput 来源对象；ProviderClient 改为借用运行时的类型化视图，移除旧附件准备接口与 live test 入口。
* **agent-runtime:** 统一子代理 Turn 汇报与协作恢复
* **studio:** SSH 密码认证与进程内密码 lease/askpass 机制移除，仅支持 ssh-agent 与密钥；桥协议 SshServerDto/SaveSshServerRequest/连接快照重塑为 别名模型，studio.sqlite 升级到 v21（ssh_servers 迁出为用户 ssh config 标记块）。

### test

* 重建公开 API 集成测试与本地模拟供应商 ([774d96e](https://github.com/ZR233/pure-lang/commit/774d96ecec15b9a52b038376c7c1a0572ba4aba9))


### Features

* **agent-runtime:** 子代理每 Turn 256 步且主代理保持无限预算 ([b840c26](https://github.com/ZR233/pure-lang/commit/b840c26faa9ae19e674d0e5ebffad572ce32b274))
* **agent-runtime:** 统一会话工作区地址并在归档时清理工作树 ([ef121ce](https://github.com/ZR233/pure-lang/commit/ef121ce7e2ecffcc1cf77a4464814bc58a61fc76))
* **model:** Coding Plan 接入智谱官方 Responses 协议端点 ([6f14a44](https://github.com/ZR233/pure-lang/commit/6f14a4407727544bcece4d6c1798ed833e922925))
* **model:** 增加 OpenAI GPT-6 Sol 与 Luna 预设 ([8ef2d9e](https://github.com/ZR233/pure-lang/commit/8ef2d9efd4fea4c78771338c644f56a4351828b6))
* **pl-core:** expose typed Thread persistence and shared search ([#67](https://github.com/ZR233/pure-lang/issues/67)) ([7c65688](https://github.com/ZR233/pure-lang/commit/7c656883ea3b19b0e4752f19e1ef08d70b740392))
* **studio:** SSH 配置统一迁移 ~/.ssh/config 并支持在 VS Code 中打开工作区 ([57dd3c7](https://github.com/ZR233/pure-lang/commit/57dd3c7a1c6bb6a263f208510c90a341bc6a824f))
* **studio:** 优化智能体列表展示 ([cf32ea7](https://github.com/ZR233/pure-lang/commit/cf32ea7f5c1c3d17c761e9eb32cdb640041c4763))
* **studio:** 增加工作区打开菜单与终端支持 ([f58d50d](https://github.com/ZR233/pure-lang/commit/f58d50d221ac3c6ac5e0b406b3da8ec16986e3ee))
* **studio:** 展示调用模型不一致 ([ba34f49](https://github.com/ZR233/pure-lang/commit/ba34f4928bc36d8ebb82be869398fe9eb3d8a1e3))
* **studio:** 支持使用 Zed 打开工作区 ([ba962da](https://github.com/ZR233/pure-lang/commit/ba962da5ba1cf467a56910ca84f8e5142e9f2bfb))
* **studio:** 支持按模型覆盖上下文自动压缩阈值 ([1fc5f8c](https://github.com/ZR233/pure-lang/commit/1fc5f8c53b6c00d33079922bd42f91196f320ad0))
* **studio:** 支持粘贴图片并优化 DeepSeek 识图 ([f2f3f02](https://github.com/ZR233/pure-lang/commit/f2f3f02891664c5da8cc697e87691361949d23b6))
* **studio:** 支持调整计划详情宽度 ([8add16d](https://github.com/ZR233/pure-lang/commit/8add16dfdde5bdaf48a0e7f1697f2b4dcd2ba0e3))
* **studio:** 新会话支持本地目录与新建工作树工作区模式 ([fbdcc45](https://github.com/ZR233/pure-lang/commit/fbdcc453d5f4f26bb0fb5f35e011454949e35d34))
* **studio:** 添加猫咪敲键盘启动动画 ([4ed10d5](https://github.com/ZR233/pure-lang/commit/4ed10d5d374b925c05c3398a565388235e166cf2))
* **studio:** 统一按会话工作区地址打开工作区 ([878ef15](https://github.com/ZR233/pure-lang/commit/878ef1503fc348e17db72796ab8ed7e17a6ff057))
* **studio:** 远程项目支持会话工作树 ([8b1a82c](https://github.com/ZR233/pure-lang/commit/8b1a82c01e81386b93afa11b45a95a719998f3c9))
* **studio:** 重构可靠历史与有界聊天窗口 ([e85b3ae](https://github.com/ZR233/pure-lang/commit/e85b3ae9d99f6b3f780749a7d133c6518f50c45f))
* **studio:** 隔离会话模型并保存 Mode 默认路由 ([1bc5407](https://github.com/ZR233/pure-lang/commit/1bc5407b48450a36c741dcadb7a6a6a1fd793873))


### Bug Fixes

* **agent-runtime:** 归档清理失败后的恢复必须落到可用会话工作区 ([17e6f7c](https://github.com/ZR233/pure-lang/commit/17e6f7c0670ca5d42203b7286ebf2264d7cdabf1))
* **agent-runtime:** 让代理直接读取本地与 SSH 工作区图片 ([da7f440](https://github.com/ZR233/pure-lang/commit/da7f440930a94e8ebdca97e07ec8b51537631bce))
* **agent-runtime:** 防止后台结果消息身份在历史裁剪后重复 ([09643f2](https://github.com/ZR233/pure-lang/commit/09643f235ec6cebdb54276b992efbac0021bf87b))
* **model:** stop advertising ignored DeepSeek web search ([#69](https://github.com/ZR233/pure-lang/issues/69)) ([dca616f](https://github.com/ZR233/pure-lang/commit/dca616f75c733c7b04c812ab4858eacf03672d8f))
* **model:** 对齐估算与请求准备的不兼容上下文分类并透出模型失败原因 ([585c100](https://github.com/ZR233/pure-lang/commit/585c1004c6b14265def2b2ff99c7a80661075d5d))
* **model:** 避免大段 SSE 响应反复解析导致超时 ([fc0bdb3](https://github.com/ZR233/pure-lang/commit/fc0bdb3545c1bc344b851dd93d9769824735979f))
* **pl-core:** 修复 SQLite Thread 用量累计与迁移 ([#68](https://github.com/ZR233/pure-lang/issues/68)) ([07262c7](https://github.com/ZR233/pure-lang/commit/07262c796d62e2aab7833dbc398b2d001177203d))
* **release:** retry transient GraphQL failures in release dry run ([3878185](https://github.com/ZR233/pure-lang/commit/3878185b436a62de9bc0b7d368ccb97dc4c73203))
* **studio:** archive unrecoverable migrations and start fresh ([43b9bfd](https://github.com/ZR233/pure-lang/commit/43b9bfd62d9ab4570653987b5bc5eaef6941b7ce))
* **studio:** classify prompt admission errors during running turns ([eea000b](https://github.com/ZR233/pure-lang/commit/eea000b5e4439bdadbc89ea518946cabc4b0f84e))
* **studio:** GUI 退出时收束远端 helper 与命令进程 ([7d59be8](https://github.com/ZR233/pure-lang/commit/7d59be81c228499c464b1640c379daa799d617ea))
* **studio:** keep checkpoint recovery advisory and sync blobs on Windows ([14d4cd4](https://github.com/ZR233/pure-lang/commit/14d4cd4aa0757e063bd8981b0222179098a4d41f))
* **studio:** show migration archive notice only once ([dd848c3](https://github.com/ZR233/pure-lang/commit/dd848c3093a9736506c2c52720f7a879c84586f4))
* **studio:** 优化 Markdown 阅读排版与代码字体 ([f0fa25b](https://github.com/ZR233/pure-lang/commit/f0fa25b03aea269d4b7e1ff69c372d6c14339961))
* **studio:** 优化并行子代理审查验收并统一中文提示词 ([6eee69a](https://github.com/ZR233/pure-lang/commit/6eee69a50e9cf1c9da6a7169abd31c2ce823f958))
* **studio:** 优化调用历史模型层级展示 ([354bd29](https://github.com/ZR233/pure-lang/commit/354bd298603cb4f3e4b2ea14bf6c8dcb13c80619))
* **studio:** 修复 Windows 下 ssh config 写入的未使用变量 ([b9eae19](https://github.com/ZR233/pure-lang/commit/b9eae199a0278dfe1ae36dfadc703929e80a8547))
* **studio:** 修复 Windows 构建及工作区打开入口 ([3ac6b80](https://github.com/ZR233/pure-lang/commit/3ac6b80aedf33670165e27ca14ac8247f276496a))
* **studio:** 修复 Windows 远程路径测试 ([#66](https://github.com/ZR233/pure-lang/issues/66)) ([d823b2b](https://github.com/ZR233/pure-lang/commit/d823b2b7033ec69bbb029d9c7430eb10c9e4568e))
* **studio:** 修复上下文详情缓存命中率消失 ([4f0b192](https://github.com/ZR233/pure-lang/commit/4f0b19207f9c6ab589ab16f61f50d71ecb88e70f))
* **studio:** 修复最新会话窗口补屏与历史分页 ([547512a](https://github.com/ZR233/pure-lang/commit/547512acf19d83aa65ca60dd9282d9896845b0e8))
* **studio:** 修复历史会话归档失败 ([d5040c0](https://github.com/ZR233/pure-lang/commit/d5040c08947fdf6823ed1528d7bcce494912f5fc))
* **studio:** 修复历史工具展开跳动与长正文重复截断 ([3d080b1](https://github.com/ZR233/pure-lang/commit/3d080b1a8dcc5805767659b1885a431b2d8a29ee))
* **studio:** 修复历史滚动与模型可用性误报 ([1d47f2a](https://github.com/ZR233/pure-lang/commit/1d47f2a2367de3fccb84eb94488a921ece10f153))
* **studio:** 修复历史翻页后滚轮无法返回最新 ([e8cf7df](https://github.com/ZR233/pure-lang/commit/e8cf7dfac3c97ebe5bacf7ceca60bc0c4e5d824e))
* **studio:** 修复历史输入绑定冲突与模型媒体预检 ([09ce64d](https://github.com/ZR233/pure-lang/commit/09ce64d0f4d78ec0518d7617229295be3f8f5c3b))
* **studio:** 修复后台输出流与原生界面验收交互 ([1c4e3c1](https://github.com/ZR233/pure-lang/commit/1c4e3c1e70cad547d6fee8dd22ae53d7f502afe6))
* **studio:** 修复子代理消息身份过早释放导致执行阻塞 ([96782de](https://github.com/ZR233/pure-lang/commit/96782de19835b355ecf34d24d7314c73795489d9))
* **studio:** 修复子会话终态唤醒与调用持久化水位 ([3f96fd7](https://github.com/ZR233/pure-lang/commit/3f96fd7857ab6fc8d5893bf8f240c1a15ab4e30b))
* **studio:** 修复存储压力并限制统计与日志保留 ([fe748d7](https://github.com/ZR233/pure-lang/commit/fe748d7432345bed4847940b3fc4c745e0ddf9b7))
* **studio:** 修复工具图片预览与放大查看 ([532ec54](https://github.com/ZR233/pure-lang/commit/532ec5495011e3c0192734edd1267249cd995530))
* **studio:** 修复晚到工具结果投影并覆盖保存故障 ([9f2059e](https://github.com/ZR233/pure-lang/commit/9f2059eb285990a2966d370ddc09b76569befab2))
* **studio:** 修复调用统计刷新与虚拟 GUI 验收 ([edb2087](https://github.com/ZR233/pure-lang/commit/edb208758abbc966a418925f61f4e947b351972e))
* **studio:** 修复迁移后性能统计丢失与持久化横幅常驻 ([de289d0](https://github.com/ZR233/pure-lang/commit/de289d0316fe24c15a1fc66e0bcc1c41ed42d2a5))
* **studio:** 修复远程工作树会话创建失败并支持运行中会话结束归档 ([8f0d3be](https://github.com/ZR233/pure-lang/commit/8f0d3bedff1987243653dad44bb5c5476768abc3))
* **studio:** 修复隐藏输入导致的历史保存阻塞 ([7594946](https://github.com/ZR233/pure-lang/commit/7594946f3389f6d34bd4395b7a74a60b20c82571))
* **studio:** 修正会话滚动高度估算与分页索引 ([8151aa1](https://github.com/ZR233/pure-lang/commit/8151aa109cb67a645f49001b0f1791fe7d8c3098))
* **studio:** 修正工作区模式测试在 Windows 下的平台假设 ([5f4e40e](https://github.com/ZR233/pure-lang/commit/5f4e40e7268aa0d2729d9a0ee33a14c909d4f7b9))
* **studio:** 同步规模验收的 SQL 历史窗口字段 ([4a7fb4c](https://github.com/ZR233/pure-lang/commit/4a7fb4cbbba7b7423868a3ec612fe0218ff33a4d))
* **studio:** 完善 Windows VS Code 系统图标适配 ([ab7697d](https://github.com/ZR233/pure-lang/commit/ab7697d8b095dc555e5afda3859db60849c63223))
* **studio:** 对齐编辑器 Markdown 样式并修复标题复制顺序 ([22bb141](https://github.com/ZR233/pure-lang/commit/22bb14120dc52760bd2434da22be16d94fbecc5c))
* **studio:** 将计划者明确为主智能体 ([37563ad](https://github.com/ZR233/pure-lang/commit/37563ad8a26e28d93c0e69c77f61161def0ec2a0))
* **studio:** 恢复重启后的计划确认状态 ([45641f4](https://github.com/ZR233/pure-lang/commit/45641f421cabbe2420960b0fde26bbf5a8560d63))
* **studio:** 按最近用户消息元信息排序会话列表 ([41bf435](https://github.com/ZR233/pure-lang/commit/41bf435b52d00993e4a6befff855e0f7b9c4f27e))
* **studio:** 整合累计缓存统计与最新主线 ([f6103d3](https://github.com/ZR233/pure-lang/commit/f6103d33ccc66f8312a93505c4127c2b219baf7d))
* **studio:** 显示工作树会话悬停路径 ([7b89baf](https://github.com/ZR233/pure-lang/commit/7b89baf0941912e6f388af0e55e7936f343a17b4))
* **studio:** 用系统 VS Code 图标替代会话更多菜单 ([f6da488](https://github.com/ZR233/pure-lang/commit/f6da488c3de98d45cfc9af958c7ba7390e7a88c4))
* **studio:** 直接启动 VS Code 工作区避免外部链接确认 ([7e847d5](https://github.com/ZR233/pure-lang/commit/7e847d535cfa8c18a35dbb686bbeef50b23ad1bc))
* **studio:** 禁止子代理继承父会话历史 ([5641815](https://github.com/ZR233/pure-lang/commit/56418155d38980d539c260644827c3c92e5e904f))
* **studio:** 移除运行中发送打断提示 ([ba5ccd3](https://github.com/ZR233/pure-lang/commit/ba5ccd32332d5bd7f35148063342ef73cbd1e927))
* **studio:** 稳定会话滚轮与滑块滚动并简化位置恢复 ([bb72122](https://github.com/ZR233/pure-lang/commit/bb72122613f7105bad8e12afcef7197971a25410))
* **studio:** 精简工作区打开菜单 ([048aa27](https://github.com/ZR233/pure-lang/commit/048aa271e577437a263e351aebadb2c7c3a1327b))
* **studio:** 统一分组模型选择并修复会话切换版本校验 ([b8cfb29](https://github.com/ZR233/pure-lang/commit/b8cfb29a2614ed31e269a0f5e1c320c628067b2d))
* **studio:** 统一智能体设置与会话模型选择器 ([46c895d](https://github.com/ZR233/pure-lang/commit/46c895dcce636ac140d7b44590d8e4055f1feb16))
* **studio:** 统一远程 worktree 路径规范化 ([833d969](https://github.com/ZR233/pure-lang/commit/833d969dc9345d5c949179fcaa0652989998ded4))
* **studio:** 自动加载选中会话并隐藏正常保存诊断 ([3d26b6f](https://github.com/ZR233/pure-lang/commit/3d26b6f64a07c8edb42920f1b7c3b892c77451d1))
* **studio:** 补齐会话恢复提交的历史引用初始化 ([aa2c7d2](https://github.com/ZR233/pure-lang/commit/aa2c7d21eee98e0e8315a91965f8df3e664854c8))
* **studio:** 让模型文本能力图标清晰可见 ([3aecf4f](https://github.com/ZR233/pure-lang/commit/3aecf4f3587c30d7c60b50f892f43bbf46934fd2))
* **studio:** 说明模型切换限制并移除 Esc 提示 ([862c344](https://github.com/ZR233/pure-lang/commit/862c344dcb5e5ca977edde3a5815f4c0f23f9e42))
* **studio:** 避免正常排队写入触发持久化诊断 ([694d61c](https://github.com/ZR233/pure-lang/commit/694d61c68b268f6b1c1b134e84d4c2a476692e59))
* **studio:** 避免远程助手链接器弃用警告 ([ede9586](https://github.com/ZR233/pure-lang/commit/ede9586de82cb6c87e4a12fc8cf094a472c71146))
* **tool:** gate Linux-only exec test helpers ([e6c392d](https://github.com/ZR233/pure-lang/commit/e6c392df74e858a97a5763fa2b3ff914f0fd2076))
* **xtask:** 仅在 Linux 编译 CMake 安装测试模块 ([dbb6d3d](https://github.com/ZR233/pure-lang/commit/dbb6d3d906ffa7f6eff1603c795e4cf0c671acee))


### Performance

* **studio:** 优化会话内存实时链路与活动界面 ([4034547](https://github.com/ZR233/pure-lang/commit/40345472ed475d3a7402b622e54ced3c6d99c13a))
* **studio:** 重构惰性聊天列表并保障本地与远程图片展示 ([744709d](https://github.com/ZR233/pure-lang/commit/744709d1e4a8ccd2ab55126ad7bb5033974e3345))


### Refactoring

* **agent-runtime:** 统一子代理 Turn 汇报与协作恢复 ([9383dbd](https://github.com/ZR233/pure-lang/commit/9383dbded5168dcb8e6161b7be3442b44ce9ff97))
* **model:** 统一协议执行栈与供应商附件处理 ([072e0ef](https://github.com/ZR233/pure-lang/commit/072e0eff43c75516288aed4acdc4b54eedc0818b))
* **storage:** 分离可靠会话存储与滚动诊断日志 ([3a3c910](https://github.com/ZR233/pure-lang/commit/3a3c9101a60d820efbdc983f8e3b54136bb51fa4))
* **studio:** replace journal with TOML checkpoints and SQLite history ([a2ee7cc](https://github.com/ZR233/pure-lang/commit/a2ee7ccc73dc851a89351cfef140804f7cb58b85))
* **studio:** 分离分页历史与实时会话流 ([6a8735c](https://github.com/ZR233/pure-lang/commit/6a8735ca39c285fa05bf78e054c826ebacb8393c))
* **studio:** 将 helper 改为桌面随包资源 ([be1823b](https://github.com/ZR233/pure-lang/commit/be1823b0c27feb2f47a5028c44e424f1639f095e))
* **xtask:** 按需编译独立 GUI 验收工具 ([1bfcf7f](https://github.com/ZR233/pure-lang/commit/1bfcf7fa5888a37ff91f4d68a4652d64dfbcc403))
* **xtask:** 精简 GUI 构建与移除闲置桥命令 ([9f1e418](https://github.com/ZR233/pure-lang/commit/9f1e4185bdd1f5a144433e215cd7f87be0d8204d))
* 收敛重复存储与工具实现 ([93c42f2](https://github.com/ZR233/pure-lang/commit/93c42f2613421ac1bbcedbffcaf34d8b90430f36))
* 清理遗留代码并合并重复逻辑 ([737e78b](https://github.com/ZR233/pure-lang/commit/737e78b095ecd37a3b3c241f88828cfed5cdf6c1))


### Documentation

* **agent-runtime:** 将系统提示词与协作规范的产品名统一为「糊来帮」 ([4a661a6](https://github.com/ZR233/pure-lang/commit/4a661a6bb2a398e58ac724dec64cade3eb5155af))
* **studio:** 明确累计缓存统计与消费者升级契约 ([f5295ad](https://github.com/ZR233/pure-lang/commit/f5295ad1d5ff315eac07c6df747e96dfb1543949))
* **studio:** 沉淀原生 GUI 人工验收技能 ([131c4c5](https://github.com/ZR233/pure-lang/commit/131c4c56ac63894151c4b8390736c750e362ea78))
* **studio:** 统一会话工作区地址并定义归档清理语义 ([d676aa7](https://github.com/ZR233/pure-lang/commit/d676aa7fd26b3f453c32521192edfb5c8df792ff))
* **studio:** 补全会话恢复对清理失败现场的处置语义 ([0ddef15](https://github.com/ZR233/pure-lang/commit/0ddef15972da3c0edee130df8a2973f72177131d))

## [4.0.0](https://github.com/ZR233/pure-lang/compare/v3.0.0...v4.0.0) (2026-09-17)


### ⚠ BREAKING CHANGES

* **studio:** Studio startTurn/steerTurn 替换为 submitPrompt；HTTP 使用 POST /api/v1/threads/{thread_id}/prompts，输入需提供稳定 inputId。
* **studio:** anywork installs independently and uses a new data root and credential service. Pure Studio users must install manually; existing settings and history are not migrated.
* **studio:** 统一暹罗浅色主题并移除系统主题偏好
* **studio:** pl.core.thread-commit 升级到 v2；保留旧 v1 数据，读取明确返回不支持版本，不提供旧格式双读。
* **core:** 移除旧 AgentRuntime 与产品协议门面；消费者改用 pl-core Thread 端口、pl-model/pl-tool 适配及 Studio 统一装配。

### Features

* **studio:** rename desktop app to anywork ([6404728](https://github.com/ZR233/pure-lang/commit/6404728fa13da6fb763e64136d1681a3e3ded2fd))
* **studio:** 增强子智能体任务概要与会话可见性 ([718c105](https://github.com/ZR233/pure-lang/commit/718c10535c9021df9ce013f12214821579778036))
* **studio:** 统一运行中消息插入与子代理续跑 ([3a575c2](https://github.com/ZR233/pure-lang/commit/3a575c2727f6817b5169dce3dca72f5ccad282b6))
* **studio:** 重构项目会话侧栏并完善项目添加流程 ([dc6f788](https://github.com/ZR233/pure-lang/commit/dc6f788116fdbad30f183dddf2e281e05ea58bef))


### Bug Fixes

* **model:** 更新 DeepSeek 模型目录与人民币定价 ([62a101a](https://github.com/ZR233/pure-lang/commit/62a101ace2e7d71451cddf5a41e649de2a98ad0a))
* **ssh:** 继承远程用户环境并完善设置重连 ([be4d5dd](https://github.com/ZR233/pure-lang/commit/be4d5ddb20292bed23be926f8036aef307e41eda))
* **studio:** warm thread directory before publishing cold activation ([e7c196f](https://github.com/ZR233/pure-lang/commit/e7c196ff89354819bfa8c5f7cc38c4015c9729d7))
* **studio:** 优化侧栏底部操作区布局 ([a299f48](https://github.com/ZR233/pure-lang/commit/a299f48d2833fe5e02a21094bcf2aa623458f42c))
* **studio:** 修复 agent 切换与 timeline 连续分页 ([4cfda01](https://github.com/ZR233/pure-lang/commit/4cfda010641bc4cdf894662f3ea620213cd126e0))
* **studio:** 修复 DeepSeek 上下文容量显示为零 ([2ac66ae](https://github.com/ZR233/pure-lang/commit/2ac66ae198376eceeb1d741cdf3e74629baabdd9))
* **studio:** 修复 Windows CI 会话备份与线程测试 ([8b75ee1](https://github.com/ZR233/pure-lang/commit/8b75ee1c0d96cb8d95ca8f8cbe9b6547539185d5))
* **studio:** 修复任务模式恢复与 GUI 验收链路 ([e9d7664](https://github.com/ZR233/pure-lang/commit/e9d766423d92e46202f1d7fa0ecc709803daddf4))
* **studio:** 修复聊天输入误显示为原始记录 ([bb93f17](https://github.com/ZR233/pure-lang/commit/bb93f17d03d7a52dc854bc659d3a6acbb425fd83))
* **studio:** 修复远程恢复阻塞并取消主会话步数限制 ([713009a](https://github.com/ZR233/pure-lang/commit/713009a86d9d21a390313a9c3d0af2e45cce16a8))
* **studio:** 修复远程重连后的会话工具绑定 ([7474e4d](https://github.com/ZR233/pure-lang/commit/7474e4d7e2ce94e3bdbd6862c716042a090d0688))
* **studio:** 在时间线按需展开已读取图片 ([1cb0da1](https://github.com/ZR233/pure-lang/commit/1cb0da11e98f83e1ba0577a09119fc9aa9c1d115))
* **studio:** 完善 GUI 中文本地化 ([1e35733](https://github.com/ZR233/pure-lang/commit/1e357333766c3769dee059bd70fdcae50be3d81d))
* **studio:** 技能列表副标题改为技能描述 ([#63](https://github.com/ZR233/pure-lang/issues/63)) ([e8b6c68](https://github.com/ZR233/pure-lang/commit/e8b6c685060f30489282405ffaad655870915184))
* **studio:** 移除侧栏重复的应用名称和标志 ([3b89bf2](https://github.com/ZR233/pure-lang/commit/3b89bf2dbb2283d677f270c162d34eea6ae0d750))
* **studio:** 缩减线程恢复回归测试运行时 ([30452a9](https://github.com/ZR233/pure-lang/commit/30452a9f85fd203201741b3014c8610abec267a0))
* **studio:** 隔离线程恢复测试的非相关工具发现 ([a5f8235](https://github.com/ZR233/pure-lang/commit/a5f8235fe31ab39239515d6a95f4cadd6e1ca8f9))


### Performance

* **studio:** 加速启动并提供分区域加载反馈 ([82c7b6b](https://github.com/ZR233/pure-lang/commit/82c7b6b199cee10b9056dff2e912d616bfed758c))


### Refactoring

* **core:** 分离通用 Thread 内核与 Studio 产品运行时 ([7c69236](https://github.com/ZR233/pure-lang/commit/7c692367dadf486f91eaf04438df30a43f831368))
* **studio:** 统一暹罗浅色主题并移除系统主题偏好 ([669d096](https://github.com/ZR233/pure-lang/commit/669d096cc62d04fdb0b99f7c3dcf3e2a1599c9b1))


### Documentation

* **design:** 重构设计文档为纯架构描述并重排编号 ([30ebc22](https://github.com/ZR233/pure-lang/commit/30ebc22d26c5edda6e5ea0f156d66ba1365eb37b))
* **skills:** 迁移通用质量技能并收敛项目协作规范 ([fa70542](https://github.com/ZR233/pure-lang/commit/fa70542a5dd4d45d37a12f0abb8600c0ebc1e5aa))
* 统一 anywork 架构演进与数据迁移规范 ([f7bf01d](https://github.com/ZR233/pure-lang/commit/f7bf01d114cb905d739a85b92c04a38bbf83c172))


### Maintenance

* **git:** 忽略旧应用构建缓存 ([91e977d](https://github.com/ZR233/pure-lang/commit/91e977dc23ddfdccde246af18c6a945e21a7df70))

## [3.0.0](https://github.com/ZR233/pure-lang/compare/v2.0.0...v3.0.0) (2026-09-08)


### ⚠ BREAKING CHANGES

* **agent-runtime:** 移除旧等待工具和 processId/yieldTimeMs 轮询协议，工具及事件源在会话创建时注册，跨 Turn 操作使用 taskId。
* **core:** 会话使用独立 sessions.sqlite；旧会话不迁移，项目和配置保留。ThreadRepository 新增 flush/shutdown 生命周期契约。
* **model:** 替换模型协议绑定、定价和计量 API；Studio 配置仅接受 schema 18，旧格式按仓库约定备份后重建，不保留旧 API 或迁移兼容层。
* **thread-mode:** 删除 Mode Skill、旧 workflow_state/submit_plan、旧 Mode 类型及兼容路径。
* **pl-model:** 两个校验方法与 WS 通道的错误类型由 String 改为类型化错误。
* **pl-model:** pl_model::X 扁平路径迁移为 pl_model::<domain>::X； pl_core 不再转发 pl_model 与 pl-protocol 的模型类型。
* **pl-lsp:** 重组模块与公开命名空间
* **pl-core:** 删除旧 Tool、TypedTool、LocalTool 及兼容注册入口，统一使用 StaticTool、DynTool、ToolExecutor 和 ToolInstallGroup。
* **agent-runtime:** expose typed turn budgets
* **studio:** Studio 本地数据库升级为 v17，并破坏性重建旧项目、Thread、附件和 Task 历史。
* **agent-runtime:** thread schema 升级至 9，并以 typed tool attachments 和 ToolMedia 替换旧工具媒体表达。
* **studio:** 移除旧消息内容、附件命令和模型能力兼容结构，统一使用 typed parts、attachment draft 与 request profile。
* **studio:** Thread wire 升级为 v7，plan_exit 仅接受严格的 plan 字段，旧 Skill payload 不再兼容恢复。
* **skills:** 原生承载 Turn Skill 指令
* **skills:** 开放宿主原生 Skill 目录注册
* **agent-runtime:** 统一 Agent 协议状态事实源
* **tool:** 删除旧工具注册、可见性与旁路执行 API，所有工具统一通过 ToolManager、AgentToolSet 和冻结 ToolPlan 注册与调用。

### Features

* **agent-runtime:** expose typed turn budgets ([ba2b345](https://github.com/ZR233/pure-lang/commit/ba2b345bc0bba25d62f7fa5a694d865b2486f4a1))
* **agent-runtime:** 优化子代理预算暂停与会话查询 ([4139317](https://github.com/ZR233/pure-lang/commit/4139317358b2e41689fd19412e323cad8294bdf3))
* **agent-runtime:** 保留产品生命周期所需语义 ([dbcba70](https://github.com/ZR233/pure-lang/commit/dbcba70eec7102ca3fbf7c7e0b12a6be6142d437))
* **agent-runtime:** 支持代理主动读取图片 ([7f057b4](https://github.com/ZR233/pure-lang/commit/7f057b4808ed9563579ef0990f32387b97c9b8f6))
* **gui:** 增加环境预检与 Web 远程验收 ([54acafa](https://github.com/ZR233/pure-lang/commit/54acafa449ad00bbc5cbe366f68356d7d0daef48))
* **model:** 增加 DeepSeek 原生联网搜索 ([585150d](https://github.com/ZR233/pure-lang/commit/585150d10c41b4e539ff72de268479ad11b88557))
* **model:** 新增 GLM-5.3-Flash 多模态模型支持 ([83cfe18](https://github.com/ZR233/pure-lang/commit/83cfe183f50f3e9496ed5c38d6b2f2357141ac5a))
* **pl-core:** 注入动态执行环境与 shell 类型 ([767f454](https://github.com/ZR233/pure-lang/commit/767f454e78a8f78039231daf3b9b6a18bd49a942))
* **release:** 分发 SSH remote helper ([c39c1ec](https://github.com/ZR233/pure-lang/commit/c39c1ec245b853e761e136c89f0e043cb4b33e75))
* **remote:** 将 SSH helper 嵌入应用二进制 ([5d37f4d](https://github.com/ZR233/pure-lang/commit/5d37f4db6eea2e9a895bf61785426752e0986908))
* **runtime:** 统一流式提交合并语义 ([307801a](https://github.com/ZR233/pure-lang/commit/307801ac8a60ea374f3228d4d9525b99e1413858))
* **skills:** 优化名称与描述发现 ([0fc595b](https://github.com/ZR233/pure-lang/commit/0fc595be0f8d32222ea62b0b2b3f8b2db5b6980e))
* **skills:** 开放宿主原生 Skill 目录注册 ([4d26311](https://github.com/ZR233/pure-lang/commit/4d26311ed481a4ae095d9af28e944c96ff29e84e))
* **studio:** add configurable subagent workspaces ([839c0a3](https://github.com/ZR233/pure-lang/commit/839c0a36ecb861f2e79c73d8fbfcce83ec9d6e1b))
* **studio:** enforce subagent-first task prompts ([cf2be0e](https://github.com/ZR233/pure-lang/commit/cf2be0e3f2653f3c84e835cfce950ccf2521cf99))
* **studio:** 优化 Timeline 等待状态动效 ([9bdc1bc](https://github.com/ZR233/pure-lang/commit/9bdc1bc3c78294d4974ac562abc8252e37143979))
* **studio:** 优化任务模式动态并行调度 ([861a39e](https://github.com/ZR233/pure-lang/commit/861a39e9dd07982061325eab9b53f6f128505c5d))
* **studio:** 在子代理时间线显示主代理消息 ([3d06631](https://github.com/ZR233/pure-lang/commit/3d06631ff0be6f0e98016911669183d155a06a85))
* **studio:** 增加会话费用与模型性能统计 ([9473f15](https://github.com/ZR233/pure-lang/commit/9473f152f8c26be2b7b7f8450065d4741ff157ca))
* **studio:** 完善 Skill Provider 与 Linux Flutter 验收 ([caaaaa8](https://github.com/ZR233/pure-lang/commit/caaaaa87f5ae5dc83dc1233be464ab2bcfee8641))
* **studio:** 完善子代理隔离与任务编排 ([01ee7c3](https://github.com/ZR233/pure-lang/commit/01ee7c39226c883505f83e2f6281683c769753a4))
* **studio:** 完善预置 Skill 资源管理 ([8566177](https://github.com/ZR233/pure-lang/commit/8566177306ec256494449bc24e856eea683a1402))
* **studio:** 实现 Timeline 端到端真流式 ([c83c0d5](https://github.com/ZR233/pure-lang/commit/c83c0d54666c01c9610c15fe34f958d18ae4963c))
* **studio:** 展示 Skill 激活状态 ([d49686d](https://github.com/ZR233/pure-lang/commit/d49686d2427979f3abccb5608b4fdb9623a0774a))
* **studio:** 按思考强度拆分 token 速度统计 ([#61](https://github.com/ZR233/pure-lang/issues/61)) ([cea925b](https://github.com/ZR233/pure-lang/commit/cea925bdbbab004183e052ec000bf04a69da9189))
* **studio:** 支持 SSH 远端路径直接输入 ([30a8ef7](https://github.com/ZR233/pure-lang/commit/30a8ef7a0f716af08a7ffff41e5e7a861157cc08))
* **studio:** 支持最小 SSH 远程开发 ([0f3aa23](https://github.com/ZR233/pure-lang/commit/0f3aa23fa6f6844f788342440fcea78611c64a84))
* **studio:** 支持对话 Web 超链接 ([6ccb07a](https://github.com/ZR233/pure-lang/commit/6ccb07ab0303e98c0f25efe752d1bfd0cfb51772))
* **studio:** 支持工具图片展示与安全预览 ([f22a37e](https://github.com/ZR233/pure-lang/commit/f22a37ee8a555c24b3c47e31297d79422fc87642))
* **studio:** 显示侧栏完整项目与会话名称 ([b3667fc](https://github.com/ZR233/pure-lang/commit/b3667fc95924537bb8850dbc6df05cf189b93d4f))
* **studio:** 自动生成并同步会话标题 ([58682b4](https://github.com/ZR233/pure-lang/commit/58682b4fc7e245d00aab20db1ee738e194e957e9))
* **studio:** 自由化简洁模式并统一完成工具 ([9082b58](https://github.com/ZR233/pure-lang/commit/9082b58ca17709219d0a08cfc618f1d0082c7cfe))
* **studio:** 重构多模态输入与模型自适应 ([8d323b3](https://github.com/ZR233/pure-lang/commit/8d323b3446bf18cae19a500f904774c703f84e7a))
* **studio:** 预置上游系统技能并提供 xtask 同步命令 ([5e6ddc0](https://github.com/ZR233/pure-lang/commit/5e6ddc09aaef6c163f706f80836de94011930cb4))
* **timeline:** integrate plan confirmation UI and functionality ([c1fdee9](https://github.com/ZR233/pure-lang/commit/c1fdee96f41b50fa5b72f826eafc01e657bb9dd1))


### Bug Fixes

* **agent-runtime:** initialize lazy restore thread events ([cc967ef](https://github.com/ZR233/pure-lang/commit/cc967ef382f263d2a82fd80e16c866a4aa52b077))
* **agent-runtime:** 修复工作流状态参数生成失败 ([c6987bb](https://github.com/ZR233/pure-lang/commit/c6987bb61ffdef2a3984f7c8cc9efae9371f7c8f))
* **agent-runtime:** 淘汰前等待 Thread 耐久化 ([89ef14f](https://github.com/ZR233/pure-lang/commit/89ef14f3c2b04c1245766e585fc4820293f656dd))
* **agent-runtime:** 限制 actor 轮询栈并统一 Turn 启动边界 ([09d4284](https://github.com/ZR233/pure-lang/commit/09d428442db1177dd80690953309dd7e7b148d11))
* **agent-runtime:** 隔离冷存储并复用任务返工上下文 ([430bb51](https://github.com/ZR233/pure-lang/commit/430bb51bdfd71eabb3b44f7d47a4946543547169))
* **build:** 避免清理被占用的发布根目录 ([c613026](https://github.com/ZR233/pure-lang/commit/c61302627648e9901f8c6808be382198a17462e4))
* **ci:** 修复 Windows 测试辅助函数告警 ([2a78096](https://github.com/ZR233/pure-lang/commit/2a78096bd34d55ae3c69749d1661c932dee70548))
* **ci:** 修复严格 clippy 检查 ([b53ebd0](https://github.com/ZR233/pure-lang/commit/b53ebd01add3897f3b13bbd7cb46e8a5c467346f))
* **ci:** 区分工作流脚本 shell ([3bbb1d4](https://github.com/ZR233/pure-lang/commit/3bbb1d4a4d6b1cd518cfeb93b32cb1350d849a18))
* **gui:** 修复 Windows Web 验收构建 ([361acab](https://github.com/ZR233/pure-lang/commit/361acab5eb4ec093f0e1bbf976791e3171a66055))
* **gui:** 修复 Windows 生成检查路径 ([0adb28c](https://github.com/ZR233/pure-lang/commit/0adb28ca7980b9a13fdb3f12e8dd9a8a37464239))
* **model:** partial WS 失败后熔断后续 Turn ([989864c](https://github.com/ZR233/pure-lang/commit/989864ca7aba15c00352d9516ed83e02aee2f31a))
* **model:** 保留 HTTP 流式供应商错误分类 ([05a6a57](https://github.com/ZR233/pure-lang/commit/05a6a57dbcd80757372ba34fb7446b0edb9000aa))
* **pl-core:** 修复 Windows 目录写边界判断 ([e9b8ac0](https://github.com/ZR233/pure-lang/commit/e9b8ac0bf2c723e913783fe06930b61b7920dc4c))
* **pl-core:** 统一目录边界的 canonical 根路径 ([59ff06c](https://github.com/ZR233/pure-lang/commit/59ff06ca73445a91253294ab351e10f301ca486b))
* **quality:** 清理重复逻辑并修复任务模式 GUI ([98beab0](https://github.com/ZR233/pure-lang/commit/98beab0728b75e203729b0843be4359d3f0fba5b))
* **remote-helper:** 修复 Windows Clippy 错误 ([d03237d](https://github.com/ZR233/pure-lang/commit/d03237d65f2c41f7e3ccda4df915a37d1b50df99))
* **remote-helper:** 修复 Windows 测试 Clippy 错误 ([91b9d71](https://github.com/ZR233/pure-lang/commit/91b9d71363ef40b357def59336124d26a984262e))
* **remote-helper:** 让协议测试脱离宿主 shell ([b4aa47f](https://github.com/ZR233/pure-lang/commit/b4aa47fe436ac8fd5c12c1290d313fc2c80ab5b9))
* **remote:** reuse loaded workspace instructions ([d984816](https://github.com/ZR233/pure-lang/commit/d9848163fc7d3855fd4bbd631edd426881ceda44))
* **remote:** 统一远端 POSIX 路径语义 ([fcbd177](https://github.com/ZR233/pure-lang/commit/fcbd177e471d9c06ad9bdc84b8beb5e6f4319f94))
* **remote:** 自动准备助手工具链并隐藏 SSH 终端 ([e438dad](https://github.com/ZR233/pure-lang/commit/e438dadf8abd2236793310653775cc49bb15c833))
* **skills:** preserve provider-owned trust roots ([3234f8a](https://github.com/ZR233/pure-lang/commit/3234f8a119fbc52e1c2742b4138d2ef859ccad89))
* **skills:** 修复标准目录发现与项目默认路径 ([8cf7f4f](https://github.com/ZR233/pure-lang/commit/8cf7f4f5d78543d68bf13e2e5055de6a9b14f11f))
* **skills:** 原生承载 Turn Skill 指令 ([df7018a](https://github.com/ZR233/pure-lang/commit/df7018a0fa3cdd3814e9855100b76893aba92561))
* **studio:** accept bound child session fallbacks ([38f6e38](https://github.com/ZR233/pure-lang/commit/38f6e3883e559580240e2c35224209a3d4f6204d))
* **studio:** accept bounded explorer step fences ([7c421d8](https://github.com/ZR233/pure-lang/commit/7c421d842f2ff60c32ecbeb7a86f230ab85e3675))
* **studio:** accept canonical agent route no-op ([aeeb579](https://github.com/ZR233/pure-lang/commit/aeeb579cec1f5ad9eb6c303787d1d904d58fdfc6))
* **studio:** adapt verifier to Rust 1.98 ([d0ddd7e](https://github.com/ZR233/pure-lang/commit/d0ddd7e6be77dee889835489922c25e5d2c7fcf8))
* **studio:** aggregate task wire evidence ([d8334f4](https://github.com/ZR233/pure-lang/commit/d8334f4cb3f35d096c279d3cccdc948edc2a6796))
* **studio:** allow reviewer progress before verdict ([88f95e1](https://github.com/ZR233/pure-lang/commit/88f95e1125a5e104d06103152e1d210cb44d0346))
* **studio:** await completed subagent workflow ([1d316f7](https://github.com/ZR233/pure-lang/commit/1d316f7972eef4846e5368a63bca8ad2aade0caa))
* **studio:** bind live explorer evidence ([c7801a1](https://github.com/ZR233/pure-lang/commit/c7801a1b83e64600eb5a07351c5f209078ac05e6))
* **studio:** bind reviewer approval evidence ([07c4b7e](https://github.com/ZR233/pure-lang/commit/07c4b7e66763bc0e20f95045467c10e27e86a8d3))
* **studio:** bind task evidence to agent receipts ([abd02b2](https://github.com/ZR233/pure-lang/commit/abd02b23f72b924b9616cdfb5a6f225185d90240))
* **studio:** bound live driver settings scroll ([a20bbe0](https://github.com/ZR233/pure-lang/commit/a20bbe0090993d4c6f586511df75c5d1eae21421))
* **studio:** bound live explorer planning scope ([ed84ed9](https://github.com/ZR233/pure-lang/commit/ed84ed911ffb7b8f81952b3fffe0a366a6a8d936))
* **studio:** complete task subagent live orchestration ([9edd1ce](https://github.com/ZR233/pure-lang/commit/9edd1cee2edd9cbbc049dbde2f2a6fd199aa6a13))
* **studio:** correct task live evidence ordering ([7a7c2a0](https://github.com/ZR233/pure-lang/commit/7a7c2a0ee4a980144e01582c39a9d8e24fc65a34))
* **studio:** count successful explorer receipts ([f41d905](https://github.com/ZR233/pure-lang/commit/f41d905a831721a34a8b2f79c3b1845504b7a8b1))
* **studio:** ignore failed spawn receipts in live verifier ([3ab7cbb](https://github.com/ZR233/pure-lang/commit/3ab7cbbf2facad6d0d26842ce5a836e85ec90523))
* **studio:** make task live fixture executable ([9c4e4f3](https://github.com/ZR233/pure-lang/commit/9c4e4f32aa71441a3e926ab46c08221c9028bfb1))
* **studio:** observe canonical agent settings revision ([f64a773](https://github.com/ZR233/pure-lang/commit/f64a773640b6154ca08c9c4b57c7c4b2023856ce))
* **studio:** require durable reviewer verdicts ([6a4d315](https://github.com/ZR233/pure-lang/commit/6a4d31541ed85517a8c82a756c1043d52eed2f74))
* **studio:** strengthen task subagent evidence ([e74de5d](https://github.com/ZR233/pure-lang/commit/e74de5d593369d539f75748af8ff259dc2e4f2d2))
* **studio:** validate every task child contract ([8cac429](https://github.com/ZR233/pure-lang/commit/8cac42933a303e6489364e9281278eaf92d09891))
* **studio:** validate live output markers ([7ce082a](https://github.com/ZR233/pure-lang/commit/7ce082a9d5fd13141ad3d75ea57c79e652a0419e))
* **studio:** validate terminal child fallbacks ([39ae11a](https://github.com/ZR233/pure-lang/commit/39ae11ab6b73ac3c203108659bdf1a3044a3e2fa))
* **studio:** 优化 Timeline 等待态布局 ([1780c2e](https://github.com/ZR233/pure-lang/commit/1780c2ec7ffd94c8b4f17b9e6557b0d4f6249d60))
* **studio:** 会话时间线文本支持选中与复制 ([746b7ac](https://github.com/ZR233/pure-lang/commit/746b7acee9f5327e21d50817a213882c27c5a9a1))
* **studio:** 使用冻结子代理配置准备工作区 ([7afc750](https://github.com/ZR233/pure-lang/commit/7afc750eea83bc7b6912b120c47e7a65d74924b0))
* **studio:** 修复 SSH 服务器添加确认流程 ([520be23](https://github.com/ZR233/pure-lang/commit/520be23ca2c308ba24572ca563724a39377c39ba))
* **studio:** 修复 SSH 项目技能目录不进入设置页 ([b025b87](https://github.com/ZR233/pure-lang/commit/b025b87b06af3fbc6d155ba0f7b38d4a78d3da71))
* **studio:** 修复 Windows worktree Git 路径 ([4b1e4d3](https://github.com/ZR233/pure-lang/commit/4b1e4d38ac16da4073171f3105a856ade8630082))
* **studio:** 修复 Windows worktree 恢复路径 ([#60](https://github.com/ZR233/pure-lang/issues/60)) ([748dc8c](https://github.com/ZR233/pure-lang/commit/748dc8c047f112757dc1bb7e50d1ffbb69994a43))
* **studio:** 修复任务工作流真实 GUI 验收 ([540a58b](https://github.com/ZR233/pure-lang/commit/540a58bbaaeb4a788b4aac819417358c552922a3))
* **studio:** 修复会话费用归集与显示 ([35e59c7](https://github.com/ZR233/pure-lang/commit/35e59c764ba93842ae873c4fd37fc13ce707bcb1))
* **studio:** 修复计划确认失败与残留交互 ([618e449](https://github.com/ZR233/pure-lang/commit/618e449952fe827d00c8c8bf9dc7efbfe5da5075))
* **studio:** 同步供应商模板默认配置 ([20d46f1](https://github.com/ZR233/pure-lang/commit/20d46f1ce27c9421bc4551edf9eb185b93ce105d))
* **studio:** 增加五次断联重试并显示重试进度 ([e8e0c93](https://github.com/ZR233/pure-lang/commit/e8e0c93007f900dbe6fa3265bd953808b59991ec))
* **studio:** 完善 Agents 设置国际化 ([4e3fa33](https://github.com/ZR233/pure-lang/commit/4e3fa33fd68c0c87b7768d74b82525b480ea1bb3))
* **studio:** 恢复不兼容配置并继续启动 ([c875be3](https://github.com/ZR233/pure-lang/commit/c875be3e86e7625e10a1360b3d858b013455bf5c))
* **studio:** 按子代理轮次验证返工整合 ([5cea504](https://github.com/ZR233/pure-lang/commit/5cea504f10ec72da6c02e3844ee6bb80ef2e0f61))
* **studio:** 明确 planning 澄清与计划提交顺序 ([6e1adab](https://github.com/ZR233/pure-lang/commit/6e1adabf08c293a2461ab835688c301a478a242b))
* **studio:** 明确工作流工具参数契约 ([e6ba2b3](https://github.com/ZR233/pure-lang/commit/e6ba2b3f785b57f13fcd4392218d0b9f415b14d2))
* **studio:** 显示会话部分未计价状态 ([468a461](https://github.com/ZR233/pure-lang/commit/468a46162d336ceac426cd8de468b47f37270bfa))
* **studio:** 校验远程项目 canonical 采用状态 ([1ca7d0f](https://github.com/ZR233/pure-lang/commit/1ca7d0f8c289eef1bb3fed2dce1d0112dedd5a58))
* **studio:** 绑定 worktree 交付提交与整合 ([3653c76](https://github.com/ZR233/pure-lang/commit/3653c76fb2add085bd8b3964d7a4c9171ebaa473))
* **studio:** 统一任务模式计划确认入口 ([0efc5a9](https://github.com/ZR233/pure-lang/commit/0efc5a92baf85217d9398f97ef1f60ea8e83d9fb))
* **studio:** 补全界面硬编码文案的国际化 ([3a1ffba](https://github.com/ZR233/pure-lang/commit/3a1ffbaf1ba25faa53e858d2d16a07b25eea9a9b))
* **studio:** 规范化 executor 工作区路径身份 ([9a4b1e3](https://github.com/ZR233/pure-lang/commit/9a4b1e3ab98f0dae5e92a61d6b4ed9887de78b83))
* **studio:** 解耦内存会话与异步持久化并修复轮次停滞 ([ab28dca](https://github.com/ZR233/pure-lang/commit/ab28dca491fafe3dd38f3bc133f1f7dabba944f3))
* **workflow:** allow partial transition wire replays ([ae4344f](https://github.com/ZR233/pure-lang/commit/ae4344fed7f88bbd675858279d31e1b2b4bc3c17))


### Refactoring

* **agent-runtime:** 统一 Agent 协议状态事实源 ([d5e49e5](https://github.com/ZR233/pure-lang/commit/d5e49e5aa7011069b873199100d15d8c8c9c63d7))
* **agent-runtime:** 统一会话工具任务与唤醒 ([56b0b32](https://github.com/ZR233/pure-lang/commit/56b0b32619f505e713e44665c588adb179639951))
* **core:** 统一动态会话条目与独立异步持久化 ([58453ab](https://github.com/ZR233/pure-lang/commit/58453ab10d33d42967ce3a2fb290899f697a9b21))
* **model:** 分层供应商能力并统一推理计量与分时计价 ([e332b00](https://github.com/ZR233/pure-lang/commit/e332b00eb352c34824cd80880313772f9d8e25ce))
* **pl-core:** 统一工具定义与动态执行框架 ([9f340eb](https://github.com/ZR233/pure-lang/commit/9f340eb02bfd0998b71afdee2e007d0ffa20045c))
* **pl-core:** 重构模块结构与 crate 根命名空间门面 ([e1d1f13](https://github.com/ZR233/pure-lang/commit/e1d1f134ac341f9522c585a4190012ae88de0f4b))
* **pl-lsp:** 重组模块与公开命名空间 ([c6adabf](https://github.com/ZR233/pure-lang/commit/c6adabfbc570dff10585673528d9bb508bfa724d))
* **pl-model,pl-core:** 按公共接口完整性重导出依赖类型 ([fac7250](https://github.com/ZR233/pure-lang/commit/fac725003bd6b1aea22bbc52866b2e6b3d546f5c))
* **pl-model:** 含糊布尔参数领域化 ([839db4c](https://github.com/ZR233/pure-lang/commit/839db4c956e4c2662157b2987096338d66102907))
* **pl-model:** 拆分超长模块并分解巨型函数 ([04f7c66](https://github.com/ZR233/pure-lang/commit/04f7c6692d85a6e0b1a6e04a01914fc42895f230))
* **pl-model:** 类型化模型校验错误 ([2690ecd](https://github.com/ZR233/pure-lang/commit/2690ecd0ec176a53df7c72f11f37b4316fad64d9))
* **pl-model:** 重组公开命名空间为域模块 ([345d6eb](https://github.com/ZR233/pure-lang/commit/345d6eba316936b4e48d94781f872b86cc39f793))
* **studio-runtime:** 重构模块结构、根命名空间门面与测试质量 ([f8a549a](https://github.com/ZR233/pure-lang/commit/f8a549af9f6034a61070d9759fb39fbd4de53491))
* **studio:** 合并重复简体中文资源 ([4937a80](https://github.com/ZR233/pure-lang/commit/4937a8075fabedba611fbe3429c4f3ed617b6c7f))
* **studio:** 统一模式与可编译工作流 ([e7fcae9](https://github.com/ZR233/pure-lang/commit/e7fcae91ba76d0f92652c4f46c868384c258fb2f))
* **studio:** 统一界面与组件并完善时间线结果展示 ([267ab40](https://github.com/ZR233/pure-lang/commit/267ab4006a5766c3cefbe6dbffbc6c3ba7e791f9))
* **studio:** 重构会话热状态与任务验收 ([dba1edb](https://github.com/ZR233/pure-lang/commit/dba1edbe9b8457c07498257a230b547343f7df5b))
* **thread-mode:** 统一 Mode 与 AgentSession Plan ([ddb256c](https://github.com/ZR233/pure-lang/commit/ddb256c27cada012dab288f5cb4bff7f84a38167))
* **tool:** 统一工具运行时 ([1d0aebf](https://github.com/ZR233/pure-lang/commit/1d0aebf1731a84cbfa98b92d2a9da3963bdad0ac))


### Documentation

* clarify authorization and validation boundaries ([7cf2459](https://github.com/ZR233/pure-lang/commit/7cf2459e4d50c83aea3afe50aa2e06c8477e9ca7))
* **pl-protocol:** 修正 TokenUsageSnapshot 来源注释 ([7ab28c4](https://github.com/ZR233/pure-lang/commit/7ab28c43dfee917a5cccd6c5f9c2a8f244bcce4f))
* **remote:** document remote instruction loading ([d3810b7](https://github.com/ZR233/pure-lang/commit/d3810b74aa274586fbd7eb267626ab2381880d7f))
* **skills:** 固化产品宿主注册语义 ([5475a20](https://github.com/ZR233/pure-lang/commit/5475a20ad25faed0df2ea2f982baf46e3ac4189e))
* **skills:** 泛化代码质量重构规范 ([5e8ba78](https://github.com/ZR233/pure-lang/commit/5e8ba789571f00f93e7b2bce203f307b358f28ed))
* **studio:** define subagent-first task orchestration ([3429097](https://github.com/ZR233/pure-lang/commit/3429097c99f5dcd636c63affc3308aba0c498d00))
* **studio:** require durable reviewer verdicts ([175ce44](https://github.com/ZR233/pure-lang/commit/175ce443ce8a6f60fd77214a5252a028637994c7))
* **workflow:** document partial wire replay semantics ([31ee90e](https://github.com/ZR233/pure-lang/commit/31ee90e986ab42d7f300fea7ad8e0df0c56c8103))
* 同步会话工具运行时与宿主入口说明 ([fd387ea](https://github.com/ZR233/pure-lang/commit/fd387eadfd1be8282cf6482cfdc514d5f2c03fd3))
* 固化 Rust 测试分层规范并清理残余兄弟测试文件 ([d528984](https://github.com/ZR233/pure-lang/commit/d528984ea4be6857a23b363a7663f3a0a01c4caa))


### Maintenance

* merge latest origin/main ([3d35393](https://github.com/ZR233/pure-lang/commit/3d35393b2037ce24908ea90f949f832e660e1a4a))
* **skills:** 清理重复的代码审查技能 ([35af488](https://github.com/ZR233/pure-lang/commit/35af4888dc208f0417831fcec8481da7bd0a7727))
* **studio:** 修复 Driver 脚本格式 ([79ae863](https://github.com/ZR233/pure-lang/commit/79ae863ebbc40643cfe8e729c2447a364bee9730))
* 添加 Rust 与测试质量项目技能 ([db0435d](https://github.com/ZR233/pure-lang/commit/db0435d3b34bd3e4155455da911a02baace013d0))

## [2.0.0](https://github.com/ZR233/pure-lang/compare/v1.0.3...v2.0.0) (2026-08-25)


### ⚠ BREAKING CHANGES

* **studio:** ThreadRepository 端口删除 flush_pending（屏障统一 awaitDurable）； StudioResolveInteractionResponse 移除 threads 字段；StudioStore 目录直写方法不再对外。
* **studio:** 建立内存权威与异步持久化
* **task:** 删除旧任务状态、旧状态工具、ProjectLease 与历史数据库兼容入口，统一使用六态 TaskRun 和 task_transition。
* **runtime:** 移除旧生命周期 Rust API、状态字符串、wire JSON、Dart model 与数据库兼容读取。
* **studio:** 重建 TaskRun、WorkUnit、ReviewRound 持久化及 HTTP、SSE、FRB、Dart 状态协议，不兼容旧数据库和恢复快照。
* **studio:** 移除旧 Bridge DTO 与宽松任务派发/完成协议，Studio 适配器统一消费新的 canonical runtime API。
* **pl-model:** 重构模型目录、provider 与运行时边界
* **studio:** UI 会话创建入口由 createThread 改为 startNewThread，项目允许零 Thread。
* **studio:** Studio 状态 API 改为无副作用查询与显式领域命令，旧接口与兼容路径全部删除。
* **agent-runtime:** 删除自研 MCP wire、client、transport 和专用 backend，仅支持 MCP 2026-07-28。
* **agent-runtime:** 移除子代理→主代理及 peer push；send_message 仅允许 parent→child。 移除 tools_without_send_message、Task 专用 task_send_message_tool 与 authorize_executor_message。thread_inputs 不再承担子代理报告语义。DB schema 升至 v6（带 v5→v6 迁移，保留既有数据）。
* **agent-runtime:** 会话活动状态改由 canonical Thread 快照单向派生，并移除多轴写入 API。
* **studio:** Studio schema 升级到 v3，旧 schema 启动时按既定策略重建数据库。
* **agent-runtime:** 增量化 wait_agents 返回协议
* **studio:** Studio 会话协议和持久层统一为 Thread、Turn、Item，旧数据库仅归档不导入。
* **studio:** Studio v10 数据库将被归档并重建为 studio_state.sqlite v11 与 studio_history.sqlite v1，不导入旧数据。
* **studio:** Studio SQLite v1-v9 改为归档后重建 v10，并移除旧协作工具、wake/continuation/delivery recovery、migration 与 raw JSON 兼容路径。
* 移除旧审批策略、旧命令别名、legacy Studio JSON/FRB 字段及 --demo-fallback。
* **studio:** session event wire 升级为 typed turn state、双通道 reasoning 与 typed mailbox presentation；旧客户端不再兼容运行期 wire。

### Features

* **agent-runtime:** 增量化 wait_agents 返回协议 ([9cf987d](https://github.com/ZR233/pure-lang/commit/9cf987d53c48761a3285bd6c7e3c4c692461465d))
* **agent-runtime:** 子代理通信改为 pull 模型并强化审查修复建议 ([#50](https://github.com/ZR233/pure-lang/issues/50)) ([72570b8](https://github.com/ZR233/pure-lang/commit/72570b84b08a60073af2985f8ff81c0438648102))
* **agent-runtime:** 支持工具发现、程序化调用和编排指标 ([e32f26b](https://github.com/ZR233/pure-lang/commit/e32f26b137483f2e98041ae9d5a2e13efcffd85f))
* **gui:** 支持 Linux 桌面平台构建 ([bddd1fd](https://github.com/ZR233/pure-lang/commit/bddd1fd46ba89fb32cef49e088acb0a925a31e06))
* **model:** derive host requests from resolved routes ([efa318a](https://github.com/ZR233/pure-lang/commit/efa318ad1469d5c0a615487d7ece38e6beb1b9d6))
* **model:** 增加 GLM-5.3 模型支持 ([#53](https://github.com/ZR233/pure-lang/issues/53)) ([01dce34](https://github.com/ZR233/pure-lang/commit/01dce34f132b9e9a3d8b33e1e8baf28bd41d2768))
* **pl-core:** client tool_search 拦截记录结构化 toolCall item ([129ec89](https://github.com/ZR233/pure-lang/commit/129ec895f0c29b232c1fd46cbc8162250711fdb8))
* **pl-core:** runtime snapshot 投影 Turn 冻结工具诊断 ([d36d076](https://github.com/ZR233/pure-lang/commit/d36d07665d02cf9110d938bab0a9cd6ed7a755ea))
* **pl-protocol:** 会话消息与 durable 线程携带 typed 工具 transcript ([52bb7cd](https://github.com/ZR233/pure-lang/commit/52bb7cd2ab765c6d084140d2ffa8c2eb9f42dba8))
* **studio:** add managed Task executors and live model test ([79661cf](https://github.com/ZR233/pure-lang/commit/79661cfc853a55b50402bafc51f6089e7a813369))
* **studio:** config.toml 支持声明自定义 LSP server ([b678606](https://github.com/ZR233/pure-lang/commit/b678606a40804d669c0a713422576431dfcabb51))
* **studio:** refine reasoning activity timeline ([8cbcf06](https://github.com/ZR233/pure-lang/commit/8cbcf06fa7b6e2f420924e8bb0bddb8d039f53bb))
* **studio:** refine tool activity display ([5fc8d25](https://github.com/ZR233/pure-lang/commit/5fc8d25303f3e8acd38b3c7160f42df0668d8fe3))
* **studio:** Timeline 提供 tool search 卡片与 LSP 工具识别 ([6ac80d8](https://github.com/ZR233/pure-lang/commit/6ac80d87e6fbbb9a60797230ff998ffa15102254))
* **studio:** unify Pure Studio identity and icon ([1cceb50](https://github.com/ZR233/pure-lang/commit/1cceb50d3b3309a3a9741e7ad7036d648a39f8d1))
* **studio:** 会话内存权威存储、GUI 分页窗口与优雅关机阶段界面 ([2cb6885](https://github.com/ZR233/pure-lang/commit/2cb688563beab920cf4422f8ebb69f874b993495))
* **studio:** 升级 SeaORM 2.0 并重构双库会话持久化 ([5410572](https://github.com/ZR233/pure-lang/commit/5410572cafd1e7605110c4cec577fdf214dee968))
* **studio:** 历史分页改用 Turn id 锚点并窗口化会话快照 ([d284965](https://github.com/ZR233/pure-lang/commit/d2849651528b5370f1a6aacdb535bca36e0a7b94))
* **studio:** 固定角色显示名称本地化 ([#48](https://github.com/ZR233/pure-lang/issues/48)) ([ed8c286](https://github.com/ZR233/pure-lang/commit/ed8c28605905ea58b1e556ced72e38a118184fee))
* **studio:** 增加 LSP 索引等活动状态显示 ([#55](https://github.com/ZR233/pure-lang/issues/55)) ([f007a01](https://github.com/ZR233/pure-lang/commit/f007a01aa1aec5b92f0773c0b49cce09535a7ab4))
* **studio:** 增加配置指南系统 Skill ([#56](https://github.com/ZR233/pure-lang/issues/56)) ([9189c58](https://github.com/ZR233/pure-lang/commit/9189c5835a8aac0046373f1c83b4944c8e25f0bf))
* **studio:** 技能页切换时自动发现项目技能并替换缓存 ([#47](https://github.com/ZR233/pure-lang/issues/47)) ([53519f4](https://github.com/ZR233/pure-lang/commit/53519f4a4c95d43fd87661007ab75464d7ead997))
* **studio:** 支持 Task 会话回退与续跑验收 ([e8826b1](https://github.com/ZR233/pure-lang/commit/e8826b1282b57907bdd3da4a6399dac8e6d15f30))
* **studio:** 新会话起始页支持选择模式、模型与思考等级 ([b6c64d8](https://github.com/ZR233/pure-lang/commit/b6c64d8b67ff72b3c23a41891c1ec73bf16848be))
* **studio:** 状态栏费用与上下文明细收进详情并动态显示 LSP 索引 ([3f155cf](https://github.com/ZR233/pure-lang/commit/3f155cfac3cfcfd5f3b25e3a80c9e42296968e35))
* **studio:** 统一 Agent Workspace 与 Planner 自主合并 ([312fd00](https://github.com/ZR233/pure-lang/commit/312fd00c5cd9e22204519120e4b8359f31ce10e8))
* **studio:** 统一 Runtime 双适配与任务编排 ([dce79b7](https://github.com/ZR233/pure-lang/commit/dce79b70f05e8efccd032cfec07556213de33c1a))
* **studio:** 设置页 Skills 列表进入即读取 catalog ([#54](https://github.com/ZR233/pure-lang/issues/54)) ([f8c0532](https://github.com/ZR233/pure-lang/commit/f8c0532ee9e6bffe9b19b50e4c8ad04883e149df))
* **studio:** 重构上下文持久化与 executor 续轮 ([b1cf092](https://github.com/ZR233/pure-lang/commit/b1cf092be0c4dd9f3baaabb815aa86c100071a7d))
* **xtask:** 增加 Flutter 和 Dart 透传命令 ([a4cd530](https://github.com/ZR233/pure-lang/commit/a4cd5307b24dbc604896fce3afb0f107597a4623))


### Bug Fixes

* **agent-runtime:** retire closed thread state ([569a709](https://github.com/ZR233/pure-lang/commit/569a7095d832e4af205770bca0b70d3566140d89))
* **agent-runtime:** 修复子代理预算卡死与消息恢复 ([e209607](https://github.com/ZR233/pure-lang/commit/e2096076ad7f1ccaf9d92aba43aa9708ebf7c6b6))
* **agent-runtime:** 命令处理状态机放堆修复 debug 栈溢出 ([d49db4a](https://github.com/ZR233/pure-lang/commit/d49db4ac3cdd56a7607f098a88147e6a48ed962c))
* **agent-runtime:** 持久化阶段进度 commentary ([85b77bd](https://github.com/ZR233/pure-lang/commit/85b77bda795e10dce0f223d9f5dbb408069c9fb6))
* **agent-runtime:** 明确工具分页与补丁参数约束 ([d95a36a](https://github.com/ZR233/pure-lang/commit/d95a36a3752d968d48e36600044db610e39fd7c4))
* **agent-runtime:** 消除 release 构建的未使用导入与 mut 警告 ([0d524bc](https://github.com/ZR233/pure-lang/commit/0d524bc4d78bd82e418cc8f6d7f0524366736f5c))
* **agent-runtime:** 移除 search_files 并开放 exec ([dd2f9a6](https://github.com/ZR233/pure-lang/commit/dd2f9a6a6d3e09b5b61d88658f4ff8ba53d41cea))
* **agent-runtime:** 防止等待唤醒误停执行者 ([80dcd3b](https://github.com/ZR233/pure-lang/commit/80dcd3ba57422ad7f3d23b3d390dfb8f04b15861))
* **ci:** 修复 Rust lint 与 Dart 格式检查 ([1dffa99](https://github.com/ZR233/pure-lang/commit/1dffa99c275d2b6ae26d3efa9e75fd1ac6f584ad))
* **ci:** 忽略依赖 ripgrep 的测试 ([a94ee5e](https://github.com/ZR233/pure-lang/commit/a94ee5e7c90f39406e324c5ed614720a4eb7c430))
* **codex:** 删除不再需要的配置文件 config.toml ([9b8ef36](https://github.com/ZR233/pure-lang/commit/9b8ef36e9615de4fd6bcfab95675af80c4db325e))
* **lsp:** 修复语义查询并确保进程完整退出 ([be8f4e5](https://github.com/ZR233/pure-lang/commit/be8f4e5947d8a9303d3fa5a3dff42359d2a8b25b))
* **model:** SSE 流中断按瞬态传输错误重试并稳定目录窗口选择 ([a38769b](https://github.com/ZR233/pure-lang/commit/a38769bf668c7c4db10b2889d4b0d00bbe8f1942))
* **patch:** tolerate stale ARB context values ([ec838f4](https://github.com/ZR233/pure-lang/commit/ec838f4172ab6644ec0568f61cfd10e97f712e56))
* **path:** keep platform-specific requirements lint-clean ([c34cb47](https://github.com/ZR233/pure-lang/commit/c34cb47ac1d274dcf83174572d70bd591fc180cf))
* preserve Flutter lock across hosted mirrors ([e4b2ce9](https://github.com/ZR233/pure-lang/commit/e4b2ce917ab659784e91a71a40fa769749dd7f9b))
* rebuild incompatible Studio databases ([e768d1f](https://github.com/ZR233/pure-lang/commit/e768d1fe335189a4f144f4730e355df38c08859e))
* **studio:** deepseek-v4-pro 切换为 Responses API ([b642748](https://github.com/ZR233/pure-lang/commit/b642748abfbf0480714fec874638c51678ccbff8))
* **studio:** isolate agent sessions and recover task delivery ([ae325ad](https://github.com/ZR233/pure-lang/commit/ae325aded1eff18a4f66a513a38160020ab7412a))
* **studio:** isolate recovery failures and add safe cleanup ([5f382e4](https://github.com/ZR233/pure-lang/commit/5f382e484d03d6be48a920e8aabb395729e9bd2d))
* **studio:** LSP repair 状态标签同步为 missingServerComponent ([239b558](https://github.com/ZR233/pure-lang/commit/239b558dbf818d1c357aa16eb3702849c4951386))
* **studio:** preserve delivery across interrupted turns ([e9772a2](https://github.com/ZR233/pure-lang/commit/e9772a2e1a53cbe9b7fb81c37c774a3b07c1a594))
* **studio:** 上下文详情无花费时费用显示 '-' 占位 ([f7b7b41](https://github.com/ZR233/pure-lang/commit/f7b7b4104e070199905b0bef1e536f4892de414c))
* **studio:** 修复 CI 验收失败（Git 身份与提交竞态） ([41561b4](https://github.com/ZR233/pure-lang/commit/41561b4ae654e728f8bd1ac4450be5fb2f077c47))
* **studio:** 修复 GUI 构建与任务执行流程 ([f13ef99](https://github.com/ZR233/pure-lang/commit/f13ef99fefbdab79809a5f42432d2e1d8da1e7e0))
* **studio:** 修复 GUI 输入后的静默失败 ([e0084fe](https://github.com/ZR233/pure-lang/commit/e0084fe70ec75b72f63f1f806a4669f2c0381e57))
* **studio:** 修复 GUI 重复构建缓存失效 ([1a98f9e](https://github.com/ZR233/pure-lang/commit/1a98f9e0444cb047f2fd3bafdd3f269b9c466826))
* **studio:** 修复 MCP HTTP 协议回退 ([44ca23f](https://github.com/ZR233/pure-lang/commit/44ca23f1fcea1e36dfc94656027a45097e78d6ef))
* **studio:** 修复 Responses 工具回放与预算中止语义 ([7935793](https://github.com/ZR233/pure-lang/commit/7935793119313b0a631153cfa173660c880b1327)), closes [#39](https://github.com/ZR233/pure-lang/issues/39)
* **studio:** 修复任务执行续接与工具调用结果展示 ([bb6e9c8](https://github.com/ZR233/pure-lang/commit/bb6e9c8e210a91015fd38cc83f0e72f7abfbd6cc))
* **studio:** 修复会话归档与空会话流程 ([610d879](https://github.com/ZR233/pure-lang/commit/610d8799977207048ffab7dc8e166ac8ac301b26))
* **studio:** 修复会话模式切换与快照同步 ([2f50a2f](https://github.com/ZR233/pure-lang/commit/2f50a2f8f355f788587a6e7951f7f1bbf10898ab))
* **studio:** 修复关机卸载读取 ref 与线程切换卡在 loading ([03c49c4](https://github.com/ZR233/pure-lang/commit/03c49c45e84fc2d465e5304c1f24d59e5441514d))
* **studio:** 修复已完成待办阻止任务结束 ([6405dc8](https://github.com/ZR233/pure-lang/commit/6405dc851fa4158c5126c0f08db006eb8a4dbf1b))
* **studio:** 修复持久化子线程导致的启动失败 ([75cf09e](https://github.com/ZR233/pure-lang/commit/75cf09e68cef57893d53f818a8211463d70c4744))
* **studio:** 修复运行时测试清理超时 ([3e97a1c](https://github.com/ZR233/pure-lang/commit/3e97a1c90704553d377098ca188616b07358fe70))
* **studio:** 修复项目清理确认无效 ([001f685](https://github.com/ZR233/pure-lang/commit/001f685959a992fa3b887792a2b9e4ccafddb683))
* **studio:** 允许缺失 Windows native assets ([dc24860](https://github.com/ZR233/pure-lang/commit/dc248606c36b88a14a197621ef6eba5c9551121c))
* **studio:** 分层处理任务失败并回传验证错误 ([72ac3d8](https://github.com/ZR233/pure-lang/commit/72ac3d802f57abbea3c684509e1b21479e63f102))
* **studio:** 后台启动 MCP 并隐藏 stdio 终端 ([868058a](https://github.com/ZR233/pure-lang/commit/868058a1deb48fb32ad02e6b22d5326847bcceb2))
* **studio:** 复用 workspace Rust bridge 产物 ([c1c4a17](https://github.com/ZR233/pure-lang/commit/c1c4a17b06fd947b4bc6997a8fdeea49e73deeb3))
* **studio:** 安全清理失败项目并防止 Planner 误打断 ([5e3a87e](https://github.com/ZR233/pure-lang/commit/5e3a87e30ed9e2219041213288cbeaada72beae2))
* **studio:** 完善任务审查与角色门禁 ([860fb60](https://github.com/ZR233/pure-lang/commit/860fb60c3a6ee199969563013d040c1c0d062668))
* **studio:** 展示流式 reasoning 内容 ([#30](https://github.com/ZR233/pure-lang/issues/30)) ([7acd2a1](https://github.com/ZR233/pure-lang/commit/7acd2a1c6d15c06b9aef87acc0b6ca1cebe93156))
* **studio:** 恢复任务计划时间线展示 ([0fe14a5](https://github.com/ZR233/pure-lang/commit/0fe14a505c7931a38deedcaa475634aa3b539d39))
* **studio:** 恢复新会话与会话归档功能 ([443acdf](https://github.com/ZR233/pure-lang/commit/443acdfe7d3164876f3fbcd4d9d25b197e619115))
* **studio:** 按模型配置 API 协议与传输 ([ed7891d](https://github.com/ZR233/pure-lang/commit/ed7891d108215baef462cb29430784ced8e22259))
* **studio:** 提交计划调整后继续规划 ([6f87a83](https://github.com/ZR233/pure-lang/commit/6f87a832825ec22ceba2dacc082e8a80cd92ebef))
* **studio:** 提升 DeepSeek 缓存命中并持久化计费 ([125a10d](https://github.com/ZR233/pure-lang/commit/125a10d6421f640abb32a311879a85133b2f252b))
* **studio:** 用户交互后从持久化新 Turn 继续 ([bfe9afa](https://github.com/ZR233/pure-lang/commit/bfe9afad26ecea9bca2b21a2be0745c15d099014))
* **studio:** 移除任务完成阶段的项目验证 ([8fea360](https://github.com/ZR233/pure-lang/commit/8fea360a06881ea87e746bd35313251162fce86b))
* **studio:** 稳定 Task 续轮、交接与工具重试 ([b7d39a6](https://github.com/ZR233/pure-lang/commit/b7d39a655228f42614f83d0b3181a8263cb84266))
* **studio:** 简化模式架构并优化任务完成条件 ([524229b](https://github.com/ZR233/pure-lang/commit/524229bcd4f361f2861b7da32ab0a9ec7b47d78d))
* **studio:** 精确钉版 file_picker 修复 CI 锁文件漂移 ([7796f87](https://github.com/ZR233/pure-lang/commit/7796f8707561bacee247e5fcf3b7cae5cf7446e7))
* **studio:** 统一后台进程配置并禁止 Windows 弹窗 ([e272677](https://github.com/ZR233/pure-lang/commit/e272677e4b684c17d9f522d844808f285a0be210))
* **studio:** 补全 zh_Hans LSP 状态翻译消除 l10n 构建警告 ([8c5cde6](https://github.com/ZR233/pure-lang/commit/8c5cde6cc44c7583819050b27dfaead65b55a19b))
* **studio:** 补齐 test_driver 目录的 dart format ([79b8f92](https://github.com/ZR233/pure-lang/commit/79b8f92239cd4396b6ec0dbc8f7cab971474ec58))
* **studio:** 规范化 pubspec.lock 为 pub.dev 源并同步解析版本 ([1620c38](https://github.com/ZR233/pure-lang/commit/1620c38db17f60c76b04a84eb473eb04fd9dcc61))
* **studio:** 避免 GUI 构建改写源码 ([d81694e](https://github.com/ZR233/pure-lang/commit/d81694e86a1f0f6071711fa6e933f6b6a842b3cb))
* **studio:** 避免 npx MCP 弹出终端 ([c0ed01f](https://github.com/ZR233/pure-lang/commit/c0ed01f918b2a37967a1c4f494d169f614b3ccc7))
* **studio:** 避免异步提交在销毁后访问状态 ([f3e7aeb](https://github.com/ZR233/pure-lang/commit/f3e7aeb463b36f64fb3ad2207c18206fd34a8791))
* **studio:** 防止 Job Object 覆盖无窗口标志 ([f209e97](https://github.com/ZR233/pure-lang/commit/f209e979bdac7493971f62470e7313300cc7f904))
* **studio:** 隐藏 npm MCP 后代进程终端 ([dacf442](https://github.com/ZR233/pure-lang/commit/dacf4422f578e127d5c7bc69b9bc070688372f39))
* **studio:** 隔离 MCP 终端并兼容旧协议 ([6ece53b](https://github.com/ZR233/pure-lang/commit/6ece53bdb2deb539efeac1c28eaffe49a2e4821a))
* **studio:** 隔离不可用项目并恢复空项目状态 ([09e19a9](https://github.com/ZR233/pure-lang/commit/09e19a93d0731a57036d08d33828aac6e992ef6f))
* **studio:** 隔离测试运行时系统凭据 ([e94f691](https://github.com/ZR233/pure-lang/commit/e94f6918e7175f7357bc7a2368c3fc8fe5adb590))
* **tool:** expose output artifact receipts to models ([7bb6999](https://github.com/ZR233/pure-lang/commit/7bb6999c8215b62f6e2071df77e3cd2fe0f0363f))
* 统一 Linux 路径与工具执行边界 ([b150194](https://github.com/ZR233/pure-lang/commit/b1501941fa467c160866dce6da070cdec254693b))


### Performance

* **agent-runtime:** 并行安全工具并限制批次结果预算 ([d760eb7](https://github.com/ZR233/pure-lang/commit/d760eb7ec3ded6f913d1fa35ed1aaa3d4d726162))
* **studio:** 优化提示词缓存与计费可观测性 ([#45](https://github.com/ZR233/pure-lang/issues/45)) ([d70ec43](https://github.com/ZR233/pure-lang/commit/d70ec435d1de900b20b798605ccd6a8d506353e4))
* **studio:** 启动异步化 MCP/LSP 探测，只等待主界面必要内容 ([b54265a](https://github.com/ZR233/pure-lang/commit/b54265a017b085bc4048a4e4609b43db7eb9c23e))


### Refactoring

* **agent-runtime:** use subscription-based planner wakeups ([1aa0589](https://github.com/ZR233/pure-lang/commit/1aa0589dd268ddccc19db972a9bc3006b4e6aeef))
* **agent-runtime:** use subscription-based planner wakeups ([b4e4c9c](https://github.com/ZR233/pure-lang/commit/b4e4c9c0119085eecd0874bcbb64fe5b1f3ac9a3))
* **agent-runtime:** 使用 rmcp 统一 MCP 工具运行时 ([d21b09c](https://github.com/ZR233/pure-lang/commit/d21b09cf000371041bfb1f820ea3b3235c042b35))
* **agent-runtime:** 使用 typed schema 定义静态工具 ([9998f45](https://github.com/ZR233/pure-lang/commit/9998f450c5762f56bdb34581e4bcb0d6e5b19cbe))
* **agent-runtime:** 收敛会话状态为单事实源 ([eeae730](https://github.com/ZR233/pure-lang/commit/eeae73047f7640875425e40a27a660940ce783db))
* **core:** ThreadEventBus 成为 timeline ordinal 唯一分配者并稳定会话选择 ([61a8fe3](https://github.com/ZR233/pure-lang/commit/61a8fe37ff9af623d771d04ed1db3fc74deb1a93))
* **core:** 复用领域结构并优化内存布局 ([256e51c](https://github.com/ZR233/pure-lang/commit/256e51c2968f4c933cc885bdf5f77ffeb485c0de))
* **core:** 模块化核心编排并复用共享结构 ([f75bfff](https://github.com/ZR233/pure-lang/commit/f75bfff51f31f6b5cff4d233a19a79df39a0abe1))
* **core:** 用 From 和 TryFrom 收口类型转换 ([14f0c37](https://github.com/ZR233/pure-lang/commit/14f0c37288e9a4da6227461fc70f94fe706b988d))
* **error:** 使用 thiserror 简化库错误定义 ([#52](https://github.com/ZR233/pure-lang/issues/52)) ([6e20b11](https://github.com/ZR233/pure-lang/commit/6e20b11f633866d34f92c00c36c6588ec0ee73fc))
* **infra:** 收敛凭据、LSP 与文件基础设施 ([76ac72e](https://github.com/ZR233/pure-lang/commit/76ac72e39441ea6942e20b74ddf71a8313b80190))
* **pl-core:** 工具注册表改为来源代际发布并统一调度 lease ([3dbc7fd](https://github.com/ZR233/pure-lang/commit/3dbc7fd8d60fc0724c9314e1baa5447b966ea1f4))
* **pl-lsp:** server 定义与生命周期迁移到数据 catalog 和 driver ([0002f4b](https://github.com/ZR233/pure-lang/commit/0002f4b6cb51caf0b7279c11ad71638b56bf7e29))
* **pl-model:** ToolCall 携带必填 call_id 与 typed 身份 ([75044e7](https://github.com/ZR233/pure-lang/commit/75044e745b62815fe028d4048b92b373c4330f23))
* **pl-model:** 移除 hosted tool search 与 Namespace 工具 wire 变体 ([5ba796b](https://github.com/ZR233/pure-lang/commit/5ba796b110ba364249c1ef743b743d2cde5c940a))
* **pl-model:** 重构模型目录、provider 与运行时边界 ([f5ff660](https://github.com/ZR233/pure-lang/commit/f5ff6608a0fecbe70b4b11c787f6db9a89e5af0b))
* **runtime:** 全仓生命周期切换为强类型状态机 ([0412d5d](https://github.com/ZR233/pure-lang/commit/0412d5d7261187905bb46f4b31bd5e2165881ddb))
* **runtime:** 收敛 Thread 状态与重复工具入口 ([2b5b595](https://github.com/ZR233/pure-lang/commit/2b5b5952fe74de677b28a01ed7f9c45037a97668))
* **studio:** active_turns 改派生，移除 runtime state 手工维护 ([c3bf8e0](https://github.com/ZR233/pure-lang/commit/c3bf8e074fa0a273bec99a4894120f9de0b29a22))
* **studio:** recovery_issues 拆为独立 StudioRecoveryRegistry ([59b2801](https://github.com/ZR233/pure-lang/commit/59b2801fb9b294563833bc7cac702c323938f2fc))
* **studio:** schema v8 精确重建替代跨版本迁移链 ([3997994](https://github.com/ZR233/pure-lang/commit/3997994827ce581d4e9bb766167a014b1c5706de))
* **studio:** turn 装配改用共享工具注册表并按来源发布任务工具 ([b58c339](https://github.com/ZR233/pure-lang/commit/b58c3398d4754b9d936ad219ab6ec6dff1e289b4))
* **studio:** 使用 futures crate 简化 boxed future/stream 类型 ([b7ec7ea](https://github.com/ZR233/pure-lang/commit/b7ec7ea5ffb5337e5fdcb2090183ae0dc203b45b))
* **studio:** 建立内存权威与异步持久化 ([a13dcd7](https://github.com/ZR233/pure-lang/commit/a13dcd7d10aa580228f365d760226cbadd2e059e))
* **studio:** 抽出 LabeledEnum trait 与 repository labels 模块 ([ca2c995](https://github.com/ZR233/pure-lang/commit/ca2c995def9f45d481d38b9e62fc931fefb5b1ca))
* **studio:** 移除 Task Git 门禁并完善 executor 创建错误 ([db687f4](https://github.com/ZR233/pure-lang/commit/db687f42bff9a3a55c4182cc6e1ce759381834d5))
* **studio:** 精简 Turn 执行器与任务审查闭环 ([3d03ec9](https://github.com/ZR233/pure-lang/commit/3d03ec9a54154c6efea416dc37608b2749576daa))
* **studio:** 统一 Thread Turn Item 会话架构 ([9743170](https://github.com/ZR233/pure-lang/commit/97431709d98ccd03a17be8945d049803f3c516e0))
* **studio:** 统一历史窗口模型修复多会话切换历史错乱 ([34d4c26](https://github.com/ZR233/pure-lang/commit/34d4c263fdabc2087bc02949cd8851183c00e128))
* **studio:** 统一目录与任务持久化为内存唯一真源 ([f097269](https://github.com/ZR233/pure-lang/commit/f097269594052b320786265143720efeee46fbc7))
* **studio:** 重构 FRB Riverpod 与 Driver 边界 ([534fd78](https://github.com/ZR233/pure-lang/commit/534fd780a75aa90a39ae255c1606d14bb60af7d7))
* **studio:** 重构 Task 数据承载状态机 ([6598c59](https://github.com/ZR233/pure-lang/commit/6598c59c68fbd4ba4beadbbb568ab560440670e0))
* **studio:** 重构 Timeline 当前 Turn 状态机 ([#34](https://github.com/ZR233/pure-lang/issues/34)) ([900841f](https://github.com/ZR233/pure-lang/commit/900841f3eefe3fcbeb9d841fbcf7aabad757a2df))
* **studio:** 重构状态查询与领域生命周期 ([5c29b12](https://github.com/ZR233/pure-lang/commit/5c29b126fdc7b0943c8a482bc454f37c0a179011))
* **task:** 按六态编排彻底重构任务模式 ([d094784](https://github.com/ZR233/pure-lang/commit/d09478433fee47d767b27f580eb1ef339f158c7d))
* 使用 From/TryFrom 简化类型转换 ([7b635ac](https://github.com/ZR233/pure-lang/commit/7b635acd054fe52d384e7b4e4b40a74a4ae0a252))
* 拆分超大模块并规范化目录结构 ([9caecb3](https://github.com/ZR233/pure-lang/commit/9caecb31fea0766e5c650b7306a254a3a5ef7bab))
* 清理旧兼容层并收敛现役架构 ([fa4b6e0](https://github.com/ZR233/pure-lang/commit/fa4b6e0dd1f5a4d6409701f845fabb16b6924739))
* 清理重复实现并收敛测试边界 ([8cf27f9](https://github.com/ZR233/pure-lang/commit/8cf27f919021e70119feae88647e075abf91143b))
* 简化 Rust 模块导入 ([8284947](https://github.com/ZR233/pure-lang/commit/8284947b1a4074708e8fe346b882179c63a25203))
* 统一内部实现并清理兼容层 ([0608907](https://github.com/ZR233/pure-lang/commit/0608907e155feb95193ecf4aca6c8b4bb9f79b70))


### Documentation

* **release:** 规范提交与 PR 标题 ([#29](https://github.com/ZR233/pure-lang/issues/29)) ([12a64a6](https://github.com/ZR233/pure-lang/commit/12a64a68f5608f0469b2b9b2db2cda6ed069e929))
* **studio:** 上下文详情费用行固定展示约定 ([777a6da](https://github.com/ZR233/pure-lang/commit/777a6da3aea1fb9f95045699d7a9dadfa05eb503))
* **studio:** 完善任务模式状态转换说明 ([5637ad6](https://github.com/ZR233/pure-lang/commit/5637ad632e5e5be8eb49f81e5eb4a87e109ad490))
* **task:** 统一任务生命周期为六状态 ([f7703e4](https://github.com/ZR233/pure-lang/commit/f7703e407cae6c1e098178d4b037ea86abe611ad))
* 同步 MCP 统一来源与命名空间发布描述 ([f629d6b](https://github.com/ZR233/pure-lang/commit/f629d6bae40ebdf3283614d3e5a064701f81719e))
* 同步工具诊断分层与 tool search 展示设计 ([7fe9f7a](https://github.com/ZR233/pure-lang/commit/7fe9f7a24abcf6a82dde1258417dedde66f3f66a))
* 同步提交前本地检查清单 ([ac7adac](https://github.com/ZR233/pure-lang/commit/ac7adac77515f92859fe7b1121dedba944a43122))
* 收敛会话与任务状态机设计 ([05f3c83](https://github.com/ZR233/pure-lang/commit/05f3c835a9764de5e2578870e784ca760ff3815f))
* 明确工具来源代际发布与 LSP/MCP 统一工具模型 ([72ea13d](https://github.com/ZR233/pure-lang/commit/72ea13dc47b21c58547e7054cb5a3352880fa9e8))
* 更新 TurnPhase 与 interaction completion 语义 ([1563780](https://github.com/ZR233/pure-lang/commit/15637807aa056ce28597c94736c32c9c28e62d19))
* 精简项目协作与命令规范 ([3b388eb](https://github.com/ZR233/pure-lang/commit/3b388ebc58edded01846328dff6f54dd3dab6448))


### Maintenance

* **repo:** 统一生成文件行尾 ([cb7fb4a](https://github.com/ZR233/pure-lang/commit/cb7fb4aeb32d42c03bca1b04b173c2201af71ca5))
* **repo:** 统一跨平台换行规则 ([93c16b8](https://github.com/ZR233/pure-lang/commit/93c16b835f04f7e9d811a782a89d49c69152578f))
* **studio:** 合并最新远端主线 ([21e4a9f](https://github.com/ZR233/pure-lang/commit/21e4a9fbf4fd867cc7f3eca7d9d58c9263cd7ef5))
* **studio:** 更新 Flutter 依赖锁定 ([7e68f8f](https://github.com/ZR233/pure-lang/commit/7e68f8f791347ce9211b6159aed0d4830319fa61))
* 忽略 pure-studio 构建产物目录 ([7c81f73](https://github.com/ZR233/pure-lang/commit/7c81f7362dd1e31f4f28772616305ec991eecc81))

## [1.0.3](https://github.com/ZR233/pure-lang/compare/v1.0.2...v1.0.3) (2026-07-23)


### Bug Fixes

* **model:** 修复 Responses WebSocket 地址族超时 ([#22](https://github.com/ZR233/pure-lang/issues/22)) ([73e5714](https://github.com/ZR233/pure-lang/commit/73e5714cac3436375d96d1147d673eeee3d38e1d))

## [1.0.2](https://github.com/ZR233/pure-lang/compare/v1.0.1...v1.0.2) (2026-07-23)


### Bug Fixes

* **filesystem:** unify linked path safety ([#20](https://github.com/ZR233/pure-lang/issues/20)) ([7b98543](https://github.com/ZR233/pure-lang/commit/7b98543de0b5c40925fda75898820ef4d64104e1))
* **studio:** skip linked paths in file tools ([#18](https://github.com/ZR233/pure-lang/issues/18)) ([0e33b7a](https://github.com/ZR233/pure-lang/commit/0e33b7af7b1c0cbd35e521ea83a3d5b5932ef842))

## 1.0.1 (2026-07-22)

- First signed Windows x64 release with in-app update support.
