---
name: native-delegation
description: "Native 派发、自动等待与结构化审查"
---

## Native 委派调用方式

一次性只读调查可用 `tools.agent_once`，自动选模时选 `profileCapabilities.explorer` 含 `oneShot` 的账号并传同组的 `modelSelection`，未提供推理档就省略 `effort`。独立调查可在一次 `run_code` 中用 `parallel` 并发。需要保留上下文、追问或实施时用 `tools.spawn_agent`，续派用 `tools.send_message`。

串行派发或续派单独返回调用结果，按运行引用等 `[child_report]` 或 `[review_report]` 自动送达，不把成员会话中的进展当作终态报告。另有独立工作且声明允许时可设 `parallel=true`。共享目录整合并停写后，独立验收用绑定实际执行者的 `reviewer`，由其用 `tools.submit_report({message=..., review=...})` 提交结论。缺少相应能力时按实际权限验收。
