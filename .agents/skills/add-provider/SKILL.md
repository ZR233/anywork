---
name: add-provider
description: Use when adding, updating, or reviewing a model provider, vendor adapter, account template, model catalog or regional pricing, or provider-specific attachment service in 糊来帮.
metadata:
  category: guides
  platforms: ["windows", "linux", "macos"]
---

# 接入或更新模型供应商

先分清要增加什么：账号模板提供创建默认值，供应商适配器解释厂商契约，模型目录定义可选模型和
参数，Files、搜索与配额等是单独的端点能力。共享 [模型层](../../../design/06-model.md) 和
[配置契约](../../../design/20-config.md) 定义所有权；[Crate 边界](../../../design/02-crates.md)
确定实现归属，不从旧供应商示例反推新供应商支持什么。

## 1. 核实官方契约

- 从官方文档索引找到目标区域的请求 schema、SDK 指南、模型列表、退役公告和价格页，记录 URL
  与核验日期。确认实际 API 族和连接方式。官方写着「OpenAI 兼容」不代表同时提供 Chat
  Completions、Responses、WebSocket、`/models` 或原生 Files。
- 按实际端点核对，区分全球／区域站、按量／订阅或兼容代理。将官方文档互相矛盾、只在示例出现、
  仅在特定版本有效或尚不能证实的能力单列。初次规划不调用付费服务或读取凭据。
- 交付模型清单时区分 **当前主推、仍可用的旧款、已公告退役、已离线及旧 ID 路由到新模型**。
  内置目录按本次范围选当前型号，不内置已宣告下线的型号；在线发现或用户显式添加是另一个边界。
  不把目录 API 的示例当成所有账户都能用的名单。
- [官方证据与验收方法](references/contract-and-validation.md) 有目录、计费、工具回放、文件
  生命周期与错误的检查方式。遇到字段名或单位不一致时先读对应小节。

## 2. 从账号到真实请求只装配一次

- 账号模板、模型能力和区域价格各有唯一来源。不要从模型名或 URL 猜协议，不跨账号填补未知值。在线发现不回写配置，界面消费 Rust 投影。
- 复用 `ResolvedModelRoute -> ModelRuntime` 和现有协议链。厂商差异留在协议 crate，不重复实现预算、重试或取消。自研须遵循仓库选型与审批规则。
- 文件服务需端点和模型同时支持，上传结果不明时禁止重发。图标需核实可分发授权，缺失时保留文字回退。
- 改动模板、目录、网关、协议绑定或资产时，按对应环节核对[装配边界](references/assembly.md)。

## 3. 验收与交付

选择能暴露具体错误的最小真实边界，拿不准时查 `test-quality`。清单/价格从公开账号目录核对；协议通过已注册 `Adapter`
发起 loopback 请求，断言 URL、头、正文、流、错误与下一轮回放。复用现有模型/文件测试证明
未改动的通用契约；有跨端变化才用 Rust 生产投影核对 Client 与 Flutter 的消费。
真实线上验收另有授权才运行；先看[协议示例](../../../code/model-protocols/README.md)是否有
对应入口，使用隔离账号和非敏感样例，不用成功的通用兼容探针证明专用能力。

变更涉及配置值域、字段或默认行为时同步内置 `studio-config` 与适用设计；
新增模板不等于重写用户配置，确需格式迁移才走现有版本边界并保护账号与凭据。
报告分别列清官方证据、模拟验证、实际地区/API 覆盖和未验证的能力。
