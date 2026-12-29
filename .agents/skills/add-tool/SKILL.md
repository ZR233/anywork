---
name: add-tool
description: Use when implementing, registering, migrating, or testing a 糊来帮 tool with pl-agent-tool and the Thread-owned RuntimeTool binding.
---

# 添加或迁移工具

通用声明与消费契约归 `pl-agent-tool`，独立工具位于 `code/tools/`，`pl-tool` 负责 Anywork 宿主适配和必要运行基础设施，Plan/workflow 等产品工具归 Studio；core 保留上下文、注册、冻结、授权与退休治理。依赖与行为见 `design/02-crates.md`、`design/09-tool-runtime.md`、`design/16-core-contracts.md`，独立作者与宿主分工见 `code/tools/README.md`，接口示例见 `code/pl-agent-tool/README.md`。

## 按问题查阅

- [作者声明、输入输出和工具发现](references/definition.md)
- [注册、Lua 调用和失败传播](references/registration.md)
- [执行域、取消和资源释放](references/lifecycle.md)
- [验证与反例](references/verification.md)
