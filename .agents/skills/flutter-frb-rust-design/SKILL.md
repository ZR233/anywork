---
name: flutter-frb-rust-design
description: 新增、修改或审查本项目 Flutter／FRB／Rust 功能时，涉及跨层分工、可变查询与事件一致性、Riverpod 状态、领域数据交付、资源所有权、页面路由或持久化边界时使用。
---

# Flutter／FRB／Rust 跨层设计

先确定数据语义、协议保证与所有者，再选择接口和组件。目标是让一项事实只有一个权威写入口，
让界面只表达观察需求与用户意图；不为每个功能新增 Manager、Facade、UseCase 或事件总线。

## 适用边界

Native 自有领域与 ACP 等
外部协议分别遵守各自保证：不能把 Native 的历史、修订、ACK、恢复或持久化机制强加给外部协议，
也不能为外部协议没有承诺的能力增加回读验证、补偿缓存或成功保证。
涉及历史、SSH 或外部会话时核对 [ACP 边界](references/data-delivery-and-lifecycle.md#acp-边界)。
现役接口以[设计索引](../../../design/README.md)所列契约为准。变更时同步文档和调用方，技能不另存 DTO、预算或依赖版本。生成和构建用 flutter-studio-build。
本地文件路径涉及跨层传递、打开/定位/另存或 Windows 长路径时，遵循 [30 本地文件路径与 Windows 规则](../../../design/30-local-paths.md) 与 `local-file-paths` 技能。

## 按问题阅读

| 问题 | 参考 |
| --- | --- |
| 分层、现有基础栈、Riverpod／Freezed、路由和草稿 | [基础栈与统一路由](references/project-stack-and-routing.md) |
| 可变列表／当前态、查询与通知竞态、快照切面和恢复范围 | [可观察查询](references/observable-queries.md) |
| 不可变历史、必要交付确认、背压、取消与关闭 | [数据交付与生命周期](references/data-delivery-and-lifecycle.md) |
| 内存与落盘交接、迁移、组件复用和验证 | [演进与验证](references/evolution-and-verification.md) |

## 开始改动前回答

1. 谁写入事实，谁只做观察？区分当前态、查询、不可变历史、回执、通知、草稿和句柄。命令、通知和查询结果归同一所有者，视图不再合并业务列表。
2. 页面只读一次还是持续观察？明确条件、排序和有界窗口。持续观察的初始值和后续变化须共享时间边界、版本和成员资格来源。不可变集合的规则不推广到所有列表，不补造通知。主时间线改动查 [Native 时间线](references/data-delivery-and-lifecycle.md#native-时间线)。
3. Future 或回执承诺什么，失效、恢复或关闭影响谁？按实际契约区分受理、执行、可查询、消费与保存。不要靠刷新、重试或额外屏障修补契约，不能影响无关历史、草稿和任务。重入关闭、呈现接管或借用回调查[异步交接与关闭](references/data-delivery-and-lifecycle.md#异步交接与关闭)。

只读镜像、有界在途数据和局部 UI 状态不是第二事实源。必要的身份检查、取消与背压不能因
“简化”直接删除；应在原 owner 内实现一次，避免逐页复制。

Rust 方法拿不准时按具体风险查 rust-code-quality、rust-api-design、rust-concurrency-safety 或 rust-unsafe-safety。
交付时说明改变的边界、删除的重复职责、保留的协议限制与实际验证范围。
