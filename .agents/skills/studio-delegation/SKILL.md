---
name: studio-delegation
description: 实现、配置或验证 Studio 子智能体分发模式、模型启用、冻结子会话路由、最终任务评价，或基于分发 Bench 免重编热调优调度提示词与技能时使用。
category: guides
---

# Studio 分发与最终评价

相关事实入口为 [协作契约](../../../design/12-collaboration.md#127-分发模式模型查询与最终评价)、
[配置契约](../../../design/20-config.md) 和 [前端状态](../../../design/25-frontend-state.md)。
配置版本以 `pl-studio-config` 的 schema 常量为准；不要仅改版本号
跳过迁移，也不要复制旧示例覆盖当前配置。配置和凭据的通用安全边界见 [配置契约](../../../design/20-config.md) 与内置 `studio-config` 技能。

## 按问题查阅

- [资格、配置和冻结路由](references/routing.md)
- [评价与生命周期](references/evaluation.md)
- [验证证据](references/verification.md)
- [分发实验与提示词调优](references/tuning.md)
