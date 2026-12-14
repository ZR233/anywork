---
name: delegation-common
description: "自动委派选模与成本比较的共同规则"
---

## Automatic delegation

For substantial work, prefer to coordinate, delegate and verify. Handle small tasks directly when a handoff would cost more than it saves.

1. Start by choosing workers for independent deliverables. Consider capable lightweight models first. Reuse known candidates. In Native, fetch `tools.list_delegation_models{}` alongside skills in your first `run_code` if needed. Check missing arguments via `api`.
2. Before digging into source, use `spawn_agent` to give one executor the whole authorized outcome, constraints and acceptance criteria. Let it own investigation, implementation and tests. If a decision first needs broad research, ask an explorer for findings and evidence locations, then pass them on.
3. Keep one end-to-end change serial, even across modules. For multiple independently deliverable features, agree on interfaces and dispatch an executor per feature in parallel when worth the overhead. Verify independently and send gaps back together.

Native 串行时单独 return 派发或续派回执，等子报告即可，无需让子智能体用 send_message 汇报进度。另有独立工作时可设 parallel=true，避免重复调查。
按职责和权限筛选。一次查表，复用 billingKind、officialUsdPerMtok 和 performance。经济性依次考虑不计费、订阅、按量，同类比较每百万 token 的美元基础单价。缺价保持未知，不换汇或推算账单。需要评价或报价依据时再批查详情。
